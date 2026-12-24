use super::sms_and_call::{CallDispatchInput, CallLogEntry, SmsDispatchInput, SmsLogEntry};
use super::*;
use crate::test_helpers::{capture_mail_service, seed_row, test_deps, unreachable_pg_pool};
use axum::extract::Path;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use ou_cache::LocalCacheBackend;
use ou_db_pg::enterprise_features::EnterpriseFeatures;
use ou_db_pg::milestones::ProjectMilestones;
use ou_db_pg::AccessChangeRelay;
use ou_delivery_ledger::{DeliveryChannel, DeliveryDispatch};
use ou_http_kit::testing::{is_behind_a_proxy, run_behind_a_proxy, TestError};
use ou_http_kit::AllowlistEntry;
use ou_notifications::email::{EmailError, EmailFileAttachment, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, EmailServerType, SendGridConfig, ServerEmailEnvironmentReading,
    ServerEmailSettings,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::messaging_push::{ExpoPushTarget, PushDeliveryLevel};
use ou_notifications::smtp_egress::HostResolver;
use ou_notifications::telephony_config::ServerTwilioConfig;
use ou_notifications::voice_sms::{AlternativeProviderConfig, TelephonyProviderKind, TwimlStep};
use parking_lot::Mutex;
use serde_json::{json, Map};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use tokio::net::TcpListener;

mod blocked_project;
mod failed_pages;
mod secret_messages;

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
        allowlist: Vec::from_iter(AllowlistEntry::parse("127.0.0.1")),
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

#[derive(Debug)]
struct AllEnterpriseFeatures;

impl EnterpriseFeatures for AllEnterpriseFeatures {
    fn is_enterprise_edition(&self) -> bool {
        true
    }

    fn is_feature_active(&self, _feature: &str) -> bool {
        true
    }
}

#[derive(Debug, Default)]
struct RecordingObserver {
    writes: Arc<Mutex<Vec<(Uuid, String, String)>>>,
}

#[async_trait::async_trait]
impl SendResultObserver for RecordingObserver {
    async fn send_result_written(&self, timeline_id: Uuid, status: &str, status_before: &str) {
        self.writes
            .lock()
            .push((timeline_id, status.to_string(), status_before.to_string()));
    }
}

#[derive(Debug)]
struct StaticHostResolver {
    result: Result<Vec<IpAddr>, String>,
}

#[async_trait::async_trait]
impl HostResolver for StaticHostResolver {
    async fn resolve(&self, _host: &str) -> Result<Vec<IpAddr>, String> {
        self.result.clone()
    }
}

fn local_ssrf_policy() -> SsrfPolicy {
    SsrfPolicy {
        allow_private_networks: true,
        allowlist: Vec::from_iter(AllowlistEntry::parse("127.0.0.1")),
        ..SsrfPolicy::default()
    }
}

async fn seed_timeline(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    status: &str,
    status_message: &str,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let pid_str = project_id.to_string();
    let policy_id = seed_row(
        pool,
        &pid_str,
        "OnCallDutyPolicy",
        json!({ "name": format!("Policy-{}", Uuid::new_v4().simple()) }),
    )
    .await?;
    let exec_id = seed_row(
        pool,
        &pid_str,
        "OnCallDutyPolicyExecutionLog",
        json!({
            "onCallDutyPolicyId": policy_id,
            "status": "Executing",
            "statusMessage": "Paging",
            "userNotificationEventType": "Incident Created",
            "triggeredByIncidentId": Value::Null,
        }),
    )
    .await?;
    let exec_tl_id = seed_row(
        pool,
        &pid_str,
        "OnCallDutyPolicyExecutionLogTimeline",
        json!({
            "onCallDutyPolicyId": policy_id,
            "onCallDutyPolicyExecutionLogId": exec_id,
            "status": "Executing",
            "statusMessage": "Paging",
            "userNotificationEventType": "Incident Created",
        }),
    )
    .await?;
    let user_log_id = seed_row(
        pool,
        &pid_str,
        "UserOnCallLog",
        json!({
            "userId": user_id,
            "onCallDutyPolicyId": policy_id,
            "onCallDutyPolicyExecutionLogId": exec_id,
            "onCallDutyPolicyExecutionLogTimelineId": exec_tl_id,
            "status": "Executing",
            "statusMessage": "Paging",
            "userNotificationEventType": "Incident Created",
        }),
    )
    .await?;
    let tl_id = seed_row(
        pool,
        &pid_str,
        "UserOnCallLogTimeline",
        json!({
            "userId": user_id,
            "userNotificationLogId": user_log_id,
            "onCallDutyPolicyId": policy_id,
            "onCallDutyPolicyExecutionLogId": exec_id,
            "onCallDutyPolicyExecutionLogTimelineId": exec_tl_id,
            "userNotificationEventType": "Incident Created",
            "status": status,
            "statusMessage": status_message,
        }),
    )
    .await?;
    Ok(Uuid::parse_str(&tl_id)?)
}

fn mock_telephony_and_chat_router() -> Router {
    Router::new()
        .route(
            "/2010-04-01/Accounts/{sid}/Messages.json",
            post(|Path(sid): Path<String>| async move {
                if sid.contains("FAIL") {
                    (
                        StatusCode::BAD_REQUEST,
                        Json(json!({"code": 21211, "message": "Invalid To number"})),
                    )
                } else {
                    (
                        StatusCode::CREATED,
                        Json(json!({"sid": format!("SM_{sid}")})),
                    )
                }
            }),
        )
        .route(
            "/2010-04-01/Accounts/{sid}/Calls.json",
            post(|Path(sid): Path<String>| async move {
                if sid.contains("FAIL") {
                    (
                        StatusCode::BAD_REQUEST,
                        Json(json!({"code": 21215, "message": "Account not authorized"})),
                    )
                } else {
                    (
                        StatusCode::CREATED,
                        Json(json!({"sid": format!("CA_{sid}")})),
                    )
                }
            }),
        )
        .route(
            "/gw-ok",
            post(|| async { (StatusCode::OK, Json(json!({"ok": true}))) }),
        )
        .route(
            "/gw-fail-empty",
            post(|| async { (StatusCode::BAD_REQUEST, "") }),
        )
        .route(
            "/gw-fail-msg",
            post(|| async { (StatusCode::BAD_REQUEST, "gateway rejected") }),
        )
        .route(
            "/v1/Account/{account}/Message/",
            post(|Path(account): Path<String>| async move {
                if account.contains("FAIL") {
                    (StatusCode::BAD_REQUEST, Json(json!({"error": "plivo bad"})))
                } else {
                    (
                        StatusCode::ACCEPTED,
                        Json(json!({"message_uuid": ["plivo-msg-1"]})),
                    )
                }
            }),
        )
        .route(
            "/v1/Account/{account}/Call/",
            post(|Path(account): Path<String>| async move {
                if account.contains("FAIL") {
                    (
                        StatusCode::BAD_REQUEST,
                        Json(json!({"error": "plivo call bad"})),
                    )
                } else {
                    (
                        StatusCode::CREATED,
                        Json(json!({"request_uuid": "plivo-call-1"})),
                    )
                }
            }),
        )
        .route(
            "/sip/call",
            post(|| async { (StatusCode::OK, Json(json!({"callId": "sip-call-1"}))) }),
        )
        .route(
            "/push/send",
            post(|body: String| async move {
                if body.contains("ExponentPushToken[gone]") {
                    (
                        StatusCode::OK,
                        Json(json!({
                            "data": [{
                                "status": "error",
                                "message": "not registered",
                                "details": {"error": "DeviceNotRegistered"}
                            }]
                        })),
                    )
                } else if body.contains("ExponentPushToken[server500]") {
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({"errors": [{"code": "INTERNAL", "message": "expo down"}]})),
                    )
                } else {
                    (
                        StatusCode::OK,
                        Json(json!({"data": [{"status": "ok", "id": "expo-ticket-99"}]})),
                    )
                }
            }),
        )
        .route("/webpush", post(|| async { (StatusCode::CREATED, "") }))
        .route(
            "/v23.0/{phone_id}/messages",
            post(|Path(phone_id): Path<String>| async move {
                if phone_id.contains("FAIL") {
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({"error": {"message": "meta failed"}})),
                    )
                } else {
                    (
                        StatusCode::OK,
                        Json(json!({"messages": [{"id": "wamid.ok.1"}]})),
                    )
                }
            }),
        )
        .route(
            "/bot{token}/sendMessage",
            post(|Path(token): Path<String>| async move {
                if token.contains("fail") {
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({"ok": false, "description": "telegram err"})),
                    )
                } else {
                    (
                        StatusCode::OK,
                        Json(json!({"ok": true, "result": {"message_id": 888}})),
                    )
                }
            }),
        )
        .route(
            "/chat.postMessage",
            post(|headers: HeaderMap| async move {
                let auth = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if auth.contains("fail-slack") {
                    (
                        StatusCode::OK,
                        Json(json!({"ok": false, "error": "channel_not_found"})),
                    )
                } else {
                    (
                        StatusCode::OK,
                        Json(json!({"ok": true, "channel": "D111", "ts": "1700.42"})),
                    )
                }
            }),
        )
        .route(
            "/{tenant}/oauth2/v2.0/token",
            post(|| async {
                (
                    StatusCode::OK,
                    Json(json!({"access_token": "teams-bot-tok", "expires_in": 3600})),
                )
            }),
        )
        .route(
            "/v3/conversations",
            post(|| async { (StatusCode::CREATED, Json(json!({"id": "conv-created-1"}))) }),
        )
        .route(
            "/v3/conversations/{conv}/activities",
            post(|| async { (StatusCode::CREATED, Json(json!({"id": "act-1"}))) }),
        )
        .route(
            "/api/v4/users/me",
            get(|| async { (StatusCode::OK, Json(json!({"id": "mm-bot-1"}))) }),
        )
        .route(
            "/api/v4/channels/direct",
            post(|headers: HeaderMap| async move {
                let auth = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if auth.contains("fail-dm") {
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({"message": "err"})),
                    )
                } else if auth.contains("no-id-dm") {
                    (StatusCode::OK, Json(json!({})))
                } else {
                    (StatusCode::CREATED, Json(json!({"id": "mm-dm-1"})))
                }
            }),
        )
        .route(
            "/api/v4/posts",
            post(|headers: HeaderMap| async move {
                let auth = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if auth.contains("fail-post") {
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({"message": "post err"})),
                    )
                } else {
                    (StatusCode::CREATED, Json(json!({"id": "mm-post-1"})))
                }
            }),
        )
        .route(
            "/webhook-ok",
            post(|| async { (StatusCode::OK, "x".repeat(2500)) }),
        )
        .route(
            "/webhook-500",
            post(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "server boom") }),
        )
        .route(
            "/webhook-400",
            post(|| async { (StatusCode::BAD_REQUEST, "bad input") }),
        )
        .route(
            "/custom-channel",
            post(|| async { (StatusCode::OK, Json(json!({"accepted": true}))) }),
        )
}

#[tokio::test]
async fn pure_helpers_formatting_labels_callbacks_and_resolver(
) -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(truncated_for_webhook_log("hello", 10), "hello");
    assert_eq!(truncated_for_webhook_log("abcdef", 3), "abc…[truncated]");

    assert_eq!(
        webhook_answer_message(&SignedWebhookDelivery {
            delivered: true,
            status_code: Some(200),
            attempts: 1,
            error: None,
            response_body: None,
        }),
        Some("Webhook delivered successfully (HTTP 200).".to_string())
    );
    assert_eq!(
        webhook_answer_message(&SignedWebhookDelivery {
            delivered: false,
            status_code: Some(503),
            attempts: 3,
            error: None,
            response_body: None,
        }),
        Some("Webhook endpoint returned status 503 after 3 attempts.".to_string())
    );
    assert_eq!(
        webhook_answer_message(&SignedWebhookDelivery {
            delivered: false,
            status_code: Some(400),
            attempts: 1,
            error: None,
            response_body: None,
        }),
        Some("Webhook endpoint returned status 400.".to_string())
    );
    assert_eq!(
        webhook_answer_message(&SignedWebhookDelivery {
            delivered: false,
            status_code: None,
            attempts: 1,
            error: Some("timeout".to_string()),
            response_body: None,
        }),
        None
    );

    let mut vars = Map::new();
    vars.insert(
        crate::owner_words::PUSH_TAG_VAR.to_string(),
        Value::String(" tag-1 ".to_string()),
    );
    vars.insert(
        crate::owner_words::PUSH_ICON_VAR.to_string(),
        Value::String("https://icon.test/a.png".to_string()),
    );
    vars.insert(
        crate::owner_words::PUSH_BADGE_VAR.to_string(),
        Value::String("   ".to_string()),
    );
    vars.insert(
        crate::owner_words::PUSH_REQUIRE_INTERACTION_VAR.to_string(),
        Value::Bool(true),
    );
    let pres = PushPresentation::from_email_vars(&vars);
    assert_eq!(pres.tag.as_deref(), Some("tag-1"));
    assert_eq!(pres.icon.as_deref(), Some("https://icon.test/a.png"));
    assert_eq!(pres.badge, None);
    assert!(pres.require_interaction);

    assert_eq!(
        workspace_delivery_channel("Slack"),
        Some(DeliveryChannel::Slack)
    );
    assert_eq!(
        workspace_delivery_channel("MicrosoftTeams"),
        Some(DeliveryChannel::MicrosoftTeams)
    );
    assert_eq!(
        workspace_delivery_channel("Mattermost"),
        Some(DeliveryChannel::Mattermost)
    );
    assert_eq!(workspace_delivery_channel("Other"), None);
    assert_eq!(
        workspace_delivery_provider("Slack"),
        DeliveryProvider::Slack
    );
    assert_eq!(
        workspace_delivery_provider("MicrosoftTeams"),
        DeliveryProvider::MicrosoftTeams
    );
    assert_eq!(
        workspace_delivery_provider("Mattermost"),
        DeliveryProvider::Mattermost
    );
    assert_eq!(workspace_delivery_provider("Other"), DeliveryProvider::None);

    let pool = unreachable_pg_pool()?;
    let mut env = EnvSource::new();
    env.set("GLOBAL_TWILIO_ACCOUNT_SID", "AC_ENV");
    env.set("GLOBAL_TWILIO_AUTH_TOKEN", "TOK_ENV");
    env.set("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER", "+15550001111");
    env.set(
        "GLOBAL_TWILIO_SMS_PHONE_NUMBERS",
        " , +15550002222 , +15550003333",
    );
    let milestones = Arc::new(ProjectMilestones::new(
        pool.clone(),
        AccessChangeRelay::new(),
        None,
    ));
    let dispatcher = ChannelDispatcher::new(pool.clone(), None, &env, false, "https://ou.test/")
        .with_milestones(milestones)
        .with_web_push_allowlist_enforced(false);
    let debug_text = format!("{dispatcher:?}");
    assert!(debug_text.contains("ChannelDispatcher"));
    assert!(debug_text.contains("has_global_twilio: true"));
    let _ = dispatcher.milestones();

    let unconfigured = ChannelDispatcher::new(pool, None, &EnvSource::new(), false, "");
    let _ = unconfigured.milestones();

    // Callback URL builders
    let log_id = Uuid::new_v4();
    assert!(dispatcher
        .twilio_sms_status_callback_url(Some(log_id), "tok")
        .is_some());
    assert!(dispatcher
        .twilio_sms_status_callback_url(Some(Uuid::nil()), "tok")
        .is_none());
    assert!(unconfigured
        .twilio_sms_status_callback_url(Some(log_id), "tok")
        .is_none());
    assert!(dispatcher
        .twilio_call_status_callback_url(Some(log_id), "tok")
        .is_some());
    assert!(unconfigured
        .twilio_call_status_callback_url(Some(log_id), "tok")
        .is_none());
    let about_tl = NotificationAbout {
        user_on_call_log_timeline_id: Some(Uuid::new_v4()),
        ..NotificationAbout::default()
    };
    assert!(dispatcher
        .twilio_call_amd_callback_url(Some(log_id), "tok", &about_tl)
        .is_some());
    assert!(dispatcher
        .twilio_call_amd_callback_url(Some(log_id), "tok", &NotificationAbout::default())
        .is_none());
    assert!(unconfigured
        .twilio_call_amd_callback_url(Some(log_id), "tok", &about_tl)
        .is_none());

    // Provider label resolution across all precedence branches
    const TO: &str = "+15552223333";
    let sc_alt = ServerTelephonyConfig {
        sms_alt_provider: Some(AlternativeProviderConfig {
            kind: TelephonyProviderKind::Smpp,
            base_url: "smpp://smsc.test:2775".to_string(),
            from: "+15551110000".to_string(),
            ..AlternativeProviderConfig::default()
        }),
        call_alt_provider: Some(AlternativeProviderConfig {
            kind: TelephonyProviderKind::SipVoiceGateway,
            base_url: "https://sip.test".to_string(),
            api_key: "k".to_string(),
            ..AlternativeProviderConfig::default()
        }),
        ..ServerTelephonyConfig::default()
    };
    assert_eq!(
        dispatcher.resolve_sms_provider_label(&None, Some(&sc_alt), TO),
        ("SMPP".to_string(), Some("+15551110000".to_string()))
    );
    assert_eq!(
        dispatcher.resolve_call_provider_label(&None, Some(&sc_alt), TO),
        ("SIP Voice Gateway".to_string(), None)
    );
    let gateway = AlternativeProviderConfig {
        kind: TelephonyProviderKind::Gateway,
        base_url: "https://gw.test".to_string(),
        api_key: "sec".to_string(),
        ..AlternativeProviderConfig::default()
    };
    let sc_gw = ServerTelephonyConfig {
        sms_alt_provider: Some(gateway.clone()),
        call_alt_provider: Some(gateway),
        ..ServerTelephonyConfig::default()
    };
    assert_eq!(
        dispatcher.resolve_sms_provider_label(&None, Some(&sc_gw), TO),
        ("Gateway".to_string(), None)
    );
    assert_eq!(
        dispatcher.resolve_call_provider_label(&None, Some(&sc_gw), TO),
        ("Gateway".to_string(), None)
    );
    let sc_tw = ServerTelephonyConfig {
        twilio: Some(ServerTwilioConfig {
            account_sid: "AC1".to_string(),
            auth_token: "T1".to_string(),
            primary_phone_number: "+1999".to_string(),
            secondary_phone_numbers: Vec::new(),
            sms_phone_numbers: vec!["+1888".to_string()],
            used_for: "Calls and SMS".to_string(),
            call_voice: None,
        }),
        ..ServerTelephonyConfig::default()
    };
    assert_eq!(
        dispatcher.resolve_sms_provider_label(&None, Some(&sc_tw), TO),
        ("Twilio".to_string(), Some("+1888".to_string()))
    );
    assert_eq!(
        dispatcher.resolve_call_provider_label(&None, Some(&sc_tw), TO),
        ("Twilio".to_string(), Some("+1999".to_string()))
    );
    let sc_empty = ServerTelephonyConfig::default();
    assert_eq!(
        dispatcher.resolve_sms_provider_label(&None, Some(&sc_empty), TO),
        ("Twilio".to_string(), Some("+15550002222".to_string()))
    );
    assert_eq!(
        dispatcher.resolve_call_provider_label(&None, Some(&sc_empty), TO),
        ("Twilio".to_string(), Some("+15550001111".to_string()))
    );
    assert_eq!(
        dispatcher.resolve_sms_provider_label(&None, None, TO),
        ("Twilio".to_string(), Some("+15550002222".to_string()))
    );
    assert_eq!(
        dispatcher.resolve_call_provider_label(&None, None, TO),
        ("Twilio".to_string(), Some("+15550001111".to_string()))
    );
    assert_eq!(
        unconfigured.resolve_sms_provider_label(&None, Some(&sc_empty), TO),
        ("Twilio".to_string(), None)
    );
    assert_eq!(
        unconfigured.resolve_call_provider_label(&None, Some(&sc_empty), TO),
        ("Twilio".to_string(), None)
    );
    assert_eq!(
        unconfigured.resolve_sms_provider_label(&None, None, TO),
        ("Twilio".to_string(), None)
    );
    assert_eq!(
        unconfigured.resolve_call_provider_label(&None, None, TO),
        ("Twilio".to_string(), None)
    );

    // resolve_url_ips_with edge cases
    let ok_res = StaticHostResolver {
        result: Ok(vec![
            IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2)),
        ]),
    };
    let ips = resolve_url_ips_with(&ok_res, "https://example.test/hook").await?;
    assert_eq!(ips.len(), 2);
    assert_eq!(
        resolve_url_ips_with(&ok_res, "http://[::1]:8080/hook").await?,
        vec![IpAddr::from([0, 0, 0, 0, 0, 0, 0, 1])]
    );
    assert!(resolve_url_ips_with(&ok_res, "not-a-url").await.is_err());
    assert!(resolve_url_ips_with(&ok_res, "mailto:a@b.com")
        .await
        .is_err());
    let empty_res = StaticHostResolver { result: Ok(vec![]) };
    assert!(resolve_url_ips_with(&empty_res, "https://empty.test")
        .await
        .is_err());
    let err_res = StaticHostResolver {
        result: Err("nxdomain".to_string()),
    };
    assert!(resolve_url_ips_with(&err_res, "https://bad.test")
        .await
        .is_err());

    Ok(())
}

#[tokio::test]
async fn live_sms_and_call_gates_providers_gateway_alt_and_log_cas(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_telephony_and_chat_router()).await;
    });

    let user_id = Uuid::parse_str(
        &seed_row(
            &pool,
            "",
            "User",
            json!({ "email": "tel@example.com", "name": "Tel User" }),
        )
        .await?,
    )?;
    let (mail_svc, _) = capture_mail_service(&pool, false);
    let observer = Arc::new(RecordingObserver::default());
    let steps = [TwimlStep::Say {
        message: "Alert triggered".to_string(),
    }];

    // 1. ProjectBlocked, ChannelDisabled, LowBalance gates for both SMS and Call.
    let blocked_proj = Uuid::parse_str(
        &seed_row(
            &pool,
            "",
            "Project",
            json!({
                "name": "Blocked",
                "isBlocked": true,
                "enableSmsNotifications": true,
                "enableCallNotifications": true,
                "smsOrCallCurrentBalanceInUSDCents": 500
            }),
        )
        .await?,
    )?;
    let disabled_proj = Uuid::parse_str(
        &seed_row(
            &pool,
            "",
            "Project",
            json!({
                "name": "Disabled",
                "enableSmsNotifications": false,
                "enableCallNotifications": false,
                "smsOrCallCurrentBalanceInUSDCents": 500
            }),
        )
        .await?,
    )?;
    let lowbal_proj = Uuid::parse_str(
        &seed_row(
            &pool,
            "",
            "Project",
            json!({
                "name": "LowBal",
                "enableSmsNotifications": true,
                "enableCallNotifications": true,
                "smsOrCallCurrentBalanceInUSDCents": 0
            }),
        )
        .await?,
    )?;
    let ok_proj = Uuid::parse_str(
        &seed_row(
            &pool,
            "",
            "Project",
            json!({
                "name": "OkProj",
                "enableSmsNotifications": true,
                "enableCallNotifications": true,
                "smsOrCallCurrentBalanceInUSDCents": 1000
            }),
        )
        .await?,
    )?;

    let mut env = EnvSource::new();
    env.set("SMS_DEFAULT_COST_IN_CENTS", "10");
    env.set("CALL_DEFAULT_COST_IN_CENTS_PER_MINUTE", "20");
    let mut base_dispatcher = ChannelDispatcher::new(
        pool.clone(),
        Some(Arc::clone(&mail_svc)),
        &env,
        true,
        "https://ou.test",
    )
    .with_twilio_base_url(format!("http://{addr}"))
    .with_ssrf_policy(local_ssrf_policy())
    .with_send_result_observer(Arc::clone(&observer) as Arc<dyn SendResultObserver>);
    let stand_in = Url::parse(&format!("http://{addr}"))?;
    base_dispatcher.alternative_dispatcher =
        std::mem::take(&mut base_dispatcher.alternative_dispatcher).asking_instead(stand_in);

    for (proj, expected_status) in [
        (blocked_proj, "Error"),
        (disabled_proj, "Error"),
        (lowbal_proj, "Low Balance"),
    ] {
        let tl_sms = seed_timeline(&pool, proj, user_id, "Sending", "Sending").await?;
        let out_sms = base_dispatcher
            .send_sms(
                "+15551230001",
                "hello",
                &NotificationAbout {
                    project_id: Some(proj),
                    user_on_call_log_timeline_id: Some(tl_sms),
                    ..NotificationAbout::default()
                },
            )
            .await;
        assert!(!out_sms.sent);
        assert_eq!(out_sms.log_status, expected_status);

        let tl_call = seed_timeline(&pool, proj, user_id, "Sending", "Calling").await?;
        let out_call = base_dispatcher
            .make_call(
                "+15551230001",
                "Alert",
                &steps,
                "en",
                None,
                &NotificationAbout {
                    project_id: Some(proj),
                    user_on_call_log_timeline_id: Some(tl_call),
                    ..NotificationAbout::default()
                },
            )
            .await;
        assert!(!out_call.sent);
        assert_eq!(out_call.log_status, expected_status);
    }
    assert!(observer.writes.lock().len() >= 6);

    // Unreachable pool triggers gate Err branches
    let bad_disp =
        ChannelDispatcher::new(unreachable_pg_pool()?, None, &env, true, "https://ou.test");
    let err_about = NotificationAbout {
        project_id: Some(ok_proj),
        user_on_call_log_timeline_id: Some(Uuid::new_v4()),
        ..NotificationAbout::default()
    };
    assert!(
        !bad_disp
            .send_sms("+15551230001", "x", &err_about)
            .await
            .sent
    );
    assert!(
        !bad_disp
            .make_call("+15551230001", "x", &steps, "en", None, &err_about)
            .await
            .sent
    );

    // 2. Unconfigured server provider (no GlobalConfig, no global_twilio)
    let out_unconf_sms = base_dispatcher
        .send_sms(
            "+15551230002",
            "hello",
            &NotificationAbout {
                project_id: Some(ok_proj),
                ..NotificationAbout::default()
            },
        )
        .await;
    assert!(!out_unconf_sms.sent);
    assert!(out_unconf_sms
        .status_message
        .starts_with("No Twilio account is set up to send SMS."));
    let out_unconf_call = base_dispatcher
        .make_call(
            "+15551230002",
            "Alert",
            &steps,
            "en",
            None,
            &NotificationAbout {
                project_id: Some(ok_proj),
                ..NotificationAbout::default()
            },
        )
        .await;
    assert!(!out_unconf_call.sent);
    assert!(out_unconf_call
        .status_message
        .starts_with("No Twilio account is set up to make phone calls."));

    // 3. Project CallSMSConfig: Twilio OK, Twilio FAIL, Incomplete, Plivo OK & FAIL, SipVoiceGateway OK
    let ok_pid = ok_proj.to_string();
    let tw_ok_cfg = Uuid::parse_str(
        &seed_row(
            &pool,
            &ok_pid,
            "ProjectCallSMSConfig",
            json!({
                "name": "ProjTwilioOk",
                "providerType": "Twilio",
                "twilioAccountSID": "AC_PROJ_OK",
                "twilioAuthToken": "tok_ok",
                "twilioPrimaryPhoneNumber": "+15550001001",
                "twilioSmsPhoneNumbers": "+15550001002",
                "twilioCallVoice": "Polly.Joanna",
                "usedFor": "Calls and SMS",
                "isProjectDefault": false
            }),
        )
        .await?,
    )?;
    let tl_p1 = seed_timeline(&pool, ok_proj, user_id, "Sending", "Sending").await?;
    let sms_p1 = base_dispatcher
        .send_sms(
            "+15552223333",
            "custom twilio sms",
            &NotificationAbout {
                project_id: Some(ok_proj),
                project_call_sms_config_id: Some(tw_ok_cfg),
                user_on_call_log_timeline_id: Some(tl_p1),
                ..NotificationAbout::default()
            },
        )
        .await;
    assert!(sms_p1.sent);
    assert_eq!(sms_p1.cost_cents, 0);

    let tl_p2 = seed_timeline(&pool, ok_proj, user_id, "Sending", "Calling").await?;
    let call_p1 = base_dispatcher
        .make_call(
            "+15552223333",
            "custom twilio call",
            &steps,
            "en",
            None,
            &NotificationAbout {
                project_id: Some(ok_proj),
                project_call_sms_config_id: Some(tw_ok_cfg),
                user_on_call_log_timeline_id: Some(tl_p2),
                ..NotificationAbout::default()
            },
        )
        .await;
    assert!(call_p1.sent);
    assert_eq!(call_p1.log_status, "Success");

    let tw_fail_cfg = Uuid::parse_str(
        &seed_row(
            &pool,
            &ok_pid,
            "ProjectCallSMSConfig",
            json!({
                "name": "ProjTwilioFail",
                "providerType": "Twilio",
                "twilioAccountSID": "AC_FAIL",
                "twilioAuthToken": "tok_fail",
                "twilioPrimaryPhoneNumber": "+15550001001",
                "usedFor": "Calls and SMS"
            }),
        )
        .await?,
    )?;
    assert!(
        !base_dispatcher
            .send_sms(
                "+15552223333",
                "fail sms",
                &NotificationAbout {
                    project_id: Some(ok_proj),
                    project_call_sms_config_id: Some(tw_fail_cfg),
                    ..NotificationAbout::default()
                },
            )
            .await
            .sent
    );
    assert!(
        !base_dispatcher
            .make_call(
                "+15552223333",
                "fail call",
                &steps,
                "en",
                None,
                &NotificationAbout {
                    project_id: Some(ok_proj),
                    project_call_sms_config_id: Some(tw_fail_cfg),
                    ..NotificationAbout::default()
                },
            )
            .await
            .sent
    );

    let incomplete_cfg = Uuid::parse_str(
        &seed_row(
            &pool,
            &ok_pid,
            "ProjectCallSMSConfig",
            json!({
                "name": "ProjIncomplete",
                "providerType": "Twilio",
                "usedFor": "Calls and SMS"
            }),
        )
        .await?,
    )?;
    assert!(base_dispatcher
        .send_sms(
            "+15552223333",
            "x",
            &NotificationAbout {
                project_id: Some(ok_proj),
                project_call_sms_config_id: Some(incomplete_cfg),
                ..NotificationAbout::default()
            },
        )
        .await
        .status_message
        .contains("incomplete"));
    assert!(base_dispatcher
        .make_call(
            "+15552223333",
            "x",
            &steps,
            "en",
            None,
            &NotificationAbout {
                project_id: Some(ok_proj),
                project_call_sms_config_id: Some(incomplete_cfg),
                ..NotificationAbout::default()
            },
        )
        .await
        .status_message
        .contains("incomplete"));

    let plivo_cfg = Uuid::parse_str(
        &seed_row(
            &pool,
            &ok_pid,
            "ProjectCallSMSConfig",
            json!({
                "name": "ProjPlivo",
                "providerType": "Plivo",
                "providerConfig": {
                    "authId": "PLIVO_OK",
                    "fromNumber": "+15559990001"
                },
                "providerSecrets": "{\"authToken\":\"plivo-sec\"}",
                "usedFor": "Calls and SMS"
            }),
        )
        .await?,
    )?;
    assert!(
        base_dispatcher
            .send_sms(
                "+15552223334",
                "plivo sms",
                &NotificationAbout {
                    project_id: Some(ok_proj),
                    project_call_sms_config_id: Some(plivo_cfg),
                    ..NotificationAbout::default()
                },
            )
            .await
            .sent
    );
    assert!(
        base_dispatcher
            .make_call(
                "+15552223334",
                "plivo call",
                &steps,
                "en",
                None,
                &NotificationAbout {
                    project_id: Some(ok_proj),
                    project_call_sms_config_id: Some(plivo_cfg),
                    ..NotificationAbout::default()
                },
            )
            .await
            .sent
    );

    let sip_cfg = Uuid::parse_str(
        &seed_row(
            &pool,
            &ok_pid,
            "ProjectCallSMSConfig",
            json!({
                "name": "ProjSip",
                "providerType": "SipVoiceGateway",
                "providerConfig": {
                    "gatewayUrl": format!("http://{addr}/sip"),
                    "fromNumber": "+15559990002"
                },
                "providerSecrets": "{\"gatewaySecret\":\"sip-sec\"}",
                "usedFor": "Calls only"
            }),
        )
        .await?,
    )?;
    assert!(
        base_dispatcher
            .make_call(
                "+15552223335",
                "sip call",
                &steps,
                "en",
                None,
                &NotificationAbout {
                    project_id: Some(ok_proj),
                    project_call_sms_config_id: Some(sip_cfg),
                    ..NotificationAbout::default()
                },
            )
            .await
            .sent
    );

    // 4. Server GlobalConfig: Gateway OK, Gateway fail (empty & message), Server Alt Plivo, Server Twilio
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" (
               "_id", "createdAt", "updatedAt", "version",
               "callAndSmsProvider", "callAndSmsGatewayUrl", "callAndSmsGatewaySecret"
           ) VALUES ($1, NOW(), NOW(), 1, 'Gateway', $2, 'gw-secret')
           ON CONFLICT ("_id") DO UPDATE
           SET "callAndSmsProvider" = EXCLUDED."callAndSmsProvider",
               "callAndSmsGatewayUrl" = EXCLUDED."callAndSmsGatewayUrl",
               "callAndSmsGatewaySecret" = EXCLUDED."callAndSmsGatewaySecret""#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .bind(format!("http://{addr}/gw-ok"))
    .execute(&pool)
    .await?;

    let gw_sms_ok = base_dispatcher
        .send_sms(
            "+15552223336",
            "gw sms",
            &NotificationAbout {
                project_id: Some(ok_proj),
                ..NotificationAbout::default()
            },
        )
        .await;
    assert!(gw_sms_ok.sent);
    assert_eq!(gw_sms_ok.cost_cents, 10);
    let gw_call_ok = base_dispatcher
        .make_call(
            "+15552223336",
            "gw call",
            &steps,
            "en",
            None,
            &NotificationAbout {
                project_id: Some(ok_proj),
                ..NotificationAbout::default()
            },
        )
        .await;
    assert!(gw_call_ok.sent);
    assert_eq!(gw_call_ok.cost_cents, 20);

    for path in ["/gw-fail-empty", "/gw-fail-msg"] {
        sqlx::query(r#"UPDATE "GlobalConfig" SET "callAndSmsGatewayUrl" = $2 WHERE "_id" = $1"#)
            .bind(GLOBAL_CONFIG_ID)
            .bind(format!("http://{addr}{path}"))
            .execute(&pool)
            .await?;
        let r_sms = base_dispatcher
            .send_sms(
                "+15552223336",
                "gw fail",
                &NotificationAbout {
                    project_id: Some(ok_proj),
                    ..NotificationAbout::default()
                },
            )
            .await;
        assert!(!r_sms.sent);
        assert!(!r_sms.status_message.is_empty());
        let r_call = base_dispatcher
            .make_call(
                "+15552223336",
                "gw fail",
                &steps,
                "en",
                None,
                &NotificationAbout {
                    project_id: Some(ok_proj),
                    ..NotificationAbout::default()
                },
            )
            .await;
        assert!(!r_call.sent);
        assert!(!r_call.status_message.is_empty());
    }

    // Server alt provider (Plivo SMS + Plivo Call + SipVoiceGateway Call) via GlobalConfig
    let plivo_json = json!({ "authId": "SRV_PLIVO", "fromNumber": "+15550009999" });
    let enc_sec = encrypt_secret_value(
        "{\"authToken\":\"srv-plivo-tok\"}",
        &env.encryption_secret_or_default(),
    );
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "callAndSmsProvider" = 'Twilio',
               "callAndSmsGatewayUrl" = NULL,
               "callAndSmsGatewaySecret" = NULL,
               "smsProvider" = 'Plivo',
               "smsProviderConfig" = $2,
               "smsProviderSecrets" = $3,
               "callProvider" = 'Plivo',
               "callProviderConfig" = $2,
               "callProviderSecrets" = $3
           WHERE "_id" = $1"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .bind(&plivo_json)
    .bind(&enc_sec)
    .execute(&pool)
    .await?;
    assert!(
        base_dispatcher
            .send_sms(
                "+15552223337",
                "srv plivo sms",
                &NotificationAbout {
                    project_id: Some(ok_proj),
                    ..NotificationAbout::default()
                },
            )
            .await
            .sent
    );
    assert!(
        base_dispatcher
            .make_call(
                "+15552223337",
                "srv plivo call",
                &steps,
                "en",
                None,
                &NotificationAbout {
                    project_id: Some(ok_proj),
                    ..NotificationAbout::default()
                },
            )
            .await
            .sent
    );

    // Server SipVoiceGateway call via GlobalConfig
    let sip_json = json!({
        "gatewayUrl": format!("http://{addr}/sip"),
        "fromNumber": "+15550008888"
    });
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "callProvider" = 'SipVoiceGateway',
               "callProviderConfig" = $2,
               "callProviderSecrets" = '{"gatewaySecret":"srv-sip"}'
           WHERE "_id" = $1"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .bind(&sip_json)
    .execute(&pool)
    .await?;
    assert!(
        base_dispatcher
            .make_call(
                "+15552223337",
                "srv sip call",
                &steps,
                "en",
                None,
                &NotificationAbout {
                    project_id: Some(ok_proj),
                    ..NotificationAbout::default()
                },
            )
            .await
            .sent
    );

    // Server Twilio via GlobalConfig (encrypted auth token + call voice)
    let enc_tw_tok = encrypt_secret_value("srv-tw-tok", &env.encryption_secret_or_default());
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "smsProvider" = NULL,
               "smsProviderConfig" = NULL,
               "smsProviderSecrets" = NULL,
               "callProvider" = NULL,
               "callProviderConfig" = NULL,
               "callProviderSecrets" = NULL,
               "twilioAccountSID" = 'AC_SRV_OK',
               "twilioAuthToken" = $2,
               "twilioPrimaryPhoneNumber" = '+15550007777',
               "twilioCallVoice" = 'Polly.Matthew'
           WHERE "_id" = $1"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .bind(&enc_tw_tok)
    .execute(&pool)
    .await?;
    assert!(
        base_dispatcher
            .send_sms(
                "+15552223338",
                "srv twilio sms",
                &NotificationAbout {
                    project_id: Some(ok_proj),
                    ..NotificationAbout::default()
                },
            )
            .await
            .sent
    );
    assert!(
        base_dispatcher
            .make_call(
                "+15552223338",
                "srv twilio call",
                &steps,
                "en",
                None,
                &NotificationAbout {
                    project_id: Some(ok_proj),
                    ..NotificationAbout::default()
                },
            )
            .await
            .sent
    );

    // Global env twilio fallback when GlobalConfig has no telephony settings
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "twilioAccountSID" = NULL, "twilioAuthToken" = NULL, "twilioPrimaryPhoneNumber" = NULL
           WHERE "_id" = $1"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .execute(&pool)
    .await?;
    let mut env_tw = EnvSource::new();
    env_tw.set("GLOBAL_TWILIO_ACCOUNT_SID", "AC_ENV_CALL");
    env_tw.set("GLOBAL_TWILIO_AUTH_TOKEN", "env_tok");
    env_tw.set("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER", "+15550006666");
    let env_disp = ChannelDispatcher::new(pool.clone(), None, &env_tw, false, "https://ou.test")
        .with_twilio_base_url(format!("http://{addr}"));
    // Without project_id exercises insert_*_log None -> Uuid::nil() and global_twilio fallback
    assert!(
        env_disp
            .send_sms("+15552223339", "env sms", &NotificationAbout::default())
            .await
            .sent
    );
    assert!(
        env_disp
            .make_call(
                "+15552223339",
                "env call",
                &steps,
                "en",
                None,
                &NotificationAbout::default(),
            )
            .await
            .sent
    );

    // Direct dispatch_sms_provider / dispatch_call_provider branches:
    // a gateway, server_cfg = None + global_twilio, and unconfigured!
    let mut delivery = DeliveryDispatch::start(DeliveryChannel::Sms);
    for (gw_path, expect_ok) in [
        ("/gw-ok", true),
        ("/gw-fail-empty", false),
        ("/gw-fail-msg", false),
    ] {
        let gateway = AlternativeProviderConfig {
            kind: TelephonyProviderKind::Gateway,
            base_url: format!("http://{addr}{gw_path}"),
            api_key: "gw-sec".into(),
            ..AlternativeProviderConfig::default()
        };
        let gw_sc = ServerTelephonyConfig {
            sms_alt_provider: Some(gateway.clone()),
            call_alt_provider: Some(gateway),
            ..ServerTelephonyConfig::default()
        };
        let sms_r = base_dispatcher
            .dispatch_sms_provider(
                &SmsDispatchInput {
                    project_cfg: &None,
                    server_cfg: Some(&gw_sc),
                    has_custom_provider: false,
                    log_id: Some(Uuid::new_v4()),
                    callback_token: "cb-tok",
                    to_number: "+15552223339",
                    sms_text: "gw direct sms",
                    about: &NotificationAbout {
                        project_id: Some(ok_proj),
                        ..NotificationAbout::default()
                    },
                },
                &mut delivery,
            )
            .await;
        assert_eq!(sms_r.is_ok(), expect_ok);
        let call_r = base_dispatcher
            .dispatch_call_provider(
                &CallDispatchInput {
                    project_cfg: &None,
                    server_cfg: Some(&gw_sc),
                    has_custom_provider: false,
                    call_log_id: Some(Uuid::new_v4()),
                    callback_token: "cb-tok",
                    to_number: "+15552223339",
                    plain_message: "gw direct call",
                    steps: &steps,
                    language: "en",
                    voice: None,
                    about: &NotificationAbout {
                        project_id: Some(ok_proj),
                        ..NotificationAbout::default()
                    },
                },
                &mut delivery,
            )
            .await;
        assert_eq!(call_r.is_ok(), expect_ok);
    }
    // server_cfg = None with global_twilio vs unconfigured
    let default_about = NotificationAbout::default();
    assert!(env_disp
        .dispatch_sms_provider(
            &SmsDispatchInput {
                project_cfg: &None,
                server_cfg: None,
                has_custom_provider: false,
                log_id: None,
                callback_token: "t",
                to_number: "+15552223339",
                sms_text: "hi",
                about: &default_about,
            },
            &mut delivery
        )
        .await
        .is_ok());
    assert!(env_disp
        .dispatch_call_provider(
            &CallDispatchInput {
                project_cfg: &None,
                server_cfg: None,
                has_custom_provider: false,
                call_log_id: None,
                callback_token: "t",
                to_number: "+15552223339",
                plain_message: "hi",
                steps: &steps,
                language: "en",
                voice: None,
                about: &default_about,
            },
            &mut delivery
        )
        .await
        .is_ok());
    let empty_disp = ChannelDispatcher::new(
        pool.clone(),
        None,
        &EnvSource::new(),
        false,
        "https://ou.test",
    );
    assert!(empty_disp
        .dispatch_sms_provider(
            &SmsDispatchInput {
                project_cfg: &None,
                server_cfg: None,
                has_custom_provider: false,
                log_id: None,
                callback_token: "t",
                to_number: "+15552223339",
                sms_text: "hi",
                about: &default_about,
            },
            &mut delivery
        )
        .await
        .is_err());
    assert!(empty_disp
        .dispatch_call_provider(
            &CallDispatchInput {
                project_cfg: &None,
                server_cfg: None,
                has_custom_provider: false,
                call_log_id: None,
                callback_token: "t",
                to_number: "+15552223339",
                plain_message: "hi",
                steps: &steps,
                language: "en",
                voice: None,
                about: &default_about,
            },
            &mut delivery
        )
        .await
        .is_err());
    let empty_server_cfg = ServerTelephonyConfig::default();
    assert!(empty_disp
        .dispatch_sms_provider(
            &SmsDispatchInput {
                project_cfg: &None,
                server_cfg: Some(&empty_server_cfg),
                has_custom_provider: false,
                log_id: None,
                callback_token: "t",
                to_number: "+15552223339",
                sms_text: "hi",
                about: &default_about,
            },
            &mut delivery
        )
        .await
        .is_err());
    assert!(empty_disp
        .dispatch_call_provider(
            &CallDispatchInput {
                project_cfg: &None,
                server_cfg: Some(&empty_server_cfg),
                has_custom_provider: false,
                call_log_id: None,
                callback_token: "t",
                to_number: "+15552223339",
                plain_message: "hi",
                steps: &steps,
                language: "en",
                voice: None,
                about: &default_about,
            },
            &mut delivery
        )
        .await
        .is_err());

    // 5. finalize_sms_log & finalize_call_log CAS fallback + nil no-op + record_timeline_send_result edge cases
    base_dispatcher
        .finalize_sms_log(Uuid::nil(), "Sent", "ok", None, 0, 1)
        .await;
    base_dispatcher
        .finalize_call_log(Uuid::nil(), "Success", "ok", None, 0, 1)
        .await;
    let sms_log_id = base_dispatcher
        .insert_sms_log(
            &SmsLogEntry {
                to_number: "+15550000000",
                from_number: Some("+15551111111"),
                sms_text: "body",
                status: "Delivered",
                status_message: "already delivered by callback",
                cost_cents: 0,
                callback_token: None,
                provider_type: Some("Twilio"),
                provider_message_id: None,
                attempts: 1,
            },
            &NotificationAbout {
                project_id: Some(ok_proj),
                ..NotificationAbout::default()
            },
        )
        .await?;
    base_dispatcher
        .finalize_sms_log(sms_log_id, "Sent", "late", Some("SM_LATE"), 10, 1)
        .await;
    let sms_cost: i32 =
        sqlx::query_scalar(r#"SELECT "smsCostInUSDCents" FROM "SmsLog" WHERE "_id" = $1"#)
            .bind(sms_log_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(sms_cost, 10);

    let call_log_id = base_dispatcher
        .insert_call_log(
            &CallLogEntry {
                to_number: "+15550000000",
                from_number: Some("+15551111111"),
                call_data: &json!({"message": "hi"}),
                status: "Completed",
                status_message: "already completed by callback",
                cost_cents: 0,
                callback_token: None,
                provider_type: Some("Twilio"),
                provider_call_id: None,
                attempts: 1,
            },
            &NotificationAbout {
                project_id: Some(ok_proj),
                ..NotificationAbout::default()
            },
        )
        .await?;
    base_dispatcher
        .finalize_call_log(call_log_id, "Success", "late", Some("CA_LATE"), 20, 1)
        .await;
    let call_cost: i32 =
        sqlx::query_scalar(r#"SELECT "callCostInUSDCents" FROM "CallLog" WHERE "_id" = $1"#)
            .bind(call_log_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(call_cost, 20);

    // Stuck-notification Error recovery vs Acknowledged non-overwrite vs missing row
    let tl_stuck = seed_timeline(
        &pool,
        ok_proj,
        user_id,
        "Error",
        STUCK_NOTIFICATION_STATUS_MESSAGE,
    )
    .await?;
    assert!(record_timeline_send_result(&pool, tl_stuck, "Sent", "recovered").await?);
    let tl_ack = seed_timeline(&pool, ok_proj, user_id, "Acknowledged", "acked").await?;
    assert!(!record_timeline_send_result(&pool, tl_ack, "Error", "should not overwrite").await?);
    assert!(!record_timeline_send_result(&pool, Uuid::new_v4(), "Sent", "missing").await?);

    server.abort();
    Ok(())
}

#[tokio::test]
async fn live_push_whatsapp_telegram_webhook_and_email_branches(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_telephony_and_chat_router()).await;
    });

    let user_id = Uuid::parse_str(
        &seed_row(
            &pool,
            "",
            "User",
            json!({ "email": "msg@example.com", "name": "Msg User" }),
        )
        .await?,
    )?;
    let ok_proj = Uuid::parse_str(
        &seed_row(
            &pool,
            "",
            "Project",
            json!({
                "name": "MsgOk",
                "enableWhatsAppNotifications": true,
                "enableTelegramNotifications": true,
                "smsOrCallCurrentBalanceInUSDCents": 200
            }),
        )
        .await?,
    )?;
    let blocked_proj = Uuid::parse_str(
        &seed_row(
            &pool,
            "",
            "Project",
            json!({
                "name": "MsgBlocked",
                "isBlocked": true,
                "enableWhatsAppNotifications": true,
                "enableTelegramNotifications": true,
                "smsOrCallCurrentBalanceInUSDCents": 200
            }),
        )
        .await?,
    )?;
    let disabled_proj = Uuid::parse_str(
        &seed_row(
            &pool,
            "",
            "Project",
            json!({
                "name": "MsgDisabled",
                "enableWhatsAppNotifications": false,
                "enableTelegramNotifications": false,
                "smsOrCallCurrentBalanceInUSDCents": 200
            }),
        )
        .await?,
    )?;
    let lowbal_proj = Uuid::parse_str(
        &seed_row(
            &pool,
            "",
            "Project",
            json!({
                "name": "MsgLowBal",
                "enableWhatsAppNotifications": true,
                "enableTelegramNotifications": true,
                "smsOrCallCurrentBalanceInUSDCents": 0
            }),
        )
        .await?,
    )?;

    let mut env = EnvSource::new();
    env.set("WHATSAPP_TEXT_DEFAULT_COST_IN_CENTS", "15");
    env.set("TELEGRAM_TEXT_DEFAULT_COST_IN_CENTS", "5");
    let cache = Arc::new(LocalCacheBackend::new(256));
    let (fail_mail, _) = capture_mail_service(&pool, true);

    let dispatcher =
        ChannelDispatcher::new(pool.clone(), Some(fail_mail), &env, true, "https://ou.test")
            .with_cache(Arc::clone(&cache) as Arc<dyn CacheBackend>)
            .with_expo_push_client(ExpoPushClient::new(
                format!("http://{addr}/push/send"),
                format!("http://{addr}/push/receipts"),
                None,
            ))
            .with_whatsapp_client(WhatsAppClient::new(format!("http://{addr}")))
            .with_telegram_client(TelegramClient::new(format!("http://{addr}")))
            .with_web_push_allowlist_enforced(false)
            .with_ssrf_policy(local_ssrf_policy());

    // 1. Push: Expo OK (enqueues receipt in cache), Expo DeviceNotRegistered (deactivates UserPush), Expo 500 (server failure), Web Push (VAPID key generation + encrypted reload)
    let ok_pid = ok_proj.to_string();
    let gone_push_id = seed_row(
        &pool,
        &ok_pid,
        "UserPush",
        json!({
            "userId": user_id,
            "deviceToken": "ExponentPushToken[gone]",
            "deviceType": "android",
            "deviceName": "Gone Phone",
            "isVerified": true
        }),
    )
    .await?;
    let tl_push = seed_timeline(&pool, ok_proj, user_id, "Sending", "Push").await?;
    let push_ok = dispatcher
        .send_push(
            ExpoPushTarget {
                to: "ExponentPushToken[ok]".to_string(),
                title: "Title".to_string(),
                body: "Body".to_string(),
                url: Some("https://ou.test/inc/1".to_string()),
                level: PushDeliveryLevel::Standard,
                sound_name: None,
                volume: None,
                platform: ou_notifications::messaging_push::ExpoPlatform::Ios,
                category_id: None,
                data: std::collections::BTreeMap::new(),
            },
            Some("ios"),
            Some("iPhone"),
            &NotificationAbout {
                project_id: Some(ok_proj),
                user_id: Some(user_id),
                user_on_call_log_timeline_id: Some(tl_push),
                ..NotificationAbout::default()
            },
        )
        .await;
    assert!(push_ok.sent);

    let push_gone = dispatcher
        .send_push(
            ExpoPushTarget {
                to: "ExponentPushToken[gone]".to_string(),
                title: "Title".to_string(),
                body: "Body".to_string(),
                url: None,
                level: PushDeliveryLevel::Standard,
                sound_name: None,
                volume: None,
                platform: ou_notifications::messaging_push::ExpoPlatform::Android,
                category_id: None,
                data: std::collections::BTreeMap::new(),
            },
            Some("android"),
            Some("Gone Phone"),
            &NotificationAbout {
                project_id: Some(ok_proj),
                ..NotificationAbout::default()
            },
        )
        .await;
    assert!(!push_gone.sent);
    let still_verified: bool =
        sqlx::query_scalar(r#"SELECT "isVerified" FROM "UserPush" WHERE "_id" = $1"#)
            .bind(Uuid::parse_str(&gone_push_id)?)
            .fetch_one(&pool)
            .await?;
    assert!(!still_verified);

    let push_500 = dispatcher
        .send_push(
            ExpoPushTarget {
                to: "ExponentPushToken[server500]".to_string(),
                title: "Title".to_string(),
                body: "Body".to_string(),
                url: None,
                level: PushDeliveryLevel::Standard,
                sound_name: None,
                volume: None,
                platform: ou_notifications::messaging_push::ExpoPlatform::Android,
                category_id: None,
                data: std::collections::BTreeMap::new(),
            },
            Some("android"),
            None,
            &NotificationAbout {
                project_id: Some(ok_proj),
                ..NotificationAbout::default()
            },
        )
        .await;
    assert!(!push_500.sent);

    // Web Push exercises load_or_create_vapid_keys (first run generates + encrypts, second run decrypts)
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version")
           VALUES ($1, NOW(), NOW(), 1)
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .execute(&pool)
    .await?;
    let web_sub = json!({
        "endpoint": format!("http://{addr}/webpush"),
        "keys": {
            "p256dh": "BEl62iUYgUivxIkv69yViEuiBIa-Ib9-SkvMeAtA3LFgDzkrxZJjSgSnfckjBJuBkr3qBUYIHBQFLXYp5Nksh8U",
            "auth": "tBHItJI5svbpez7KI4CCXg"
        }
    })
    .to_string();
    for _ in 0..2 {
        let wp = dispatcher
            .send_push(
                ExpoPushTarget {
                    to: web_sub.clone(),
                    title: "Web Alert".to_string(),
                    body: "Disk high".to_string(),
                    url: Some("https://ou.test".to_string()),
                    level: PushDeliveryLevel::Standard,
                    sound_name: None,
                    volume: None,
                    platform: ou_notifications::messaging_push::ExpoPlatform::Android,
                    category_id: None,
                    data: std::collections::BTreeMap::new(),
                },
                Some("web"),
                Some("Chrome"),
                &NotificationAbout {
                    project_id: Some(ok_proj),
                    ..NotificationAbout::default()
                },
            )
            .await;
        assert!(wp.sent, "web push failed: {}", wp.status_message);
    }

    // 2. WhatsApp & Telegram gates (Blocked, Disabled, LowBalance, DB error) + missing/incomplete credentials + OK/Error
    let wa_vars = HashMap::from([("1".to_string(), "Incident #1".to_string())]);
    let wa_order = vec!["1".to_string()];
    for (proj, expected_status) in [
        (blocked_proj, "Error"),
        (disabled_proj, "Error"),
        (lowbal_proj, "Low Balance"),
    ] {
        let tl_wa = seed_timeline(&pool, proj, user_id, "Sending", "WA").await?;
        let wa_out = dispatcher
            .send_whatsapp(
                "+15551112222",
                "tpl_alert",
                "en",
                "Alert {{1}}",
                &wa_order,
                &wa_vars,
                "Alert Incident #1",
                &NotificationAbout {
                    project_id: Some(proj),
                    user_on_call_log_timeline_id: Some(tl_wa),
                    ..NotificationAbout::default()
                },
            )
            .await;
        assert!(!wa_out.sent);
        assert_eq!(wa_out.log_status, expected_status);

        let tl_tg = seed_timeline(&pool, proj, user_id, "Sending", "TG").await?;
        let tg_out = dispatcher
            .send_telegram(
                "12345",
                "Alert!",
                Some("HTML"),
                &NotificationAbout {
                    project_id: Some(proj),
                    user_on_call_log_timeline_id: Some(tl_tg),
                    ..NotificationAbout::default()
                },
            )
            .await;
        assert!(!tg_out.sent);
        assert_eq!(tg_out.log_status, expected_status);
    }

    // DB error on WhatsApp & Telegram gates
    let bad_disp =
        ChannelDispatcher::new(unreachable_pg_pool()?, None, &env, true, "https://ou.test");
    let err_about = NotificationAbout {
        project_id: Some(ok_proj),
        user_on_call_log_timeline_id: Some(Uuid::new_v4()),
        ..NotificationAbout::default()
    };
    assert!(
        !bad_disp
            .send_whatsapp(
                "+1555",
                "t",
                "en",
                "b",
                &[],
                &HashMap::new(),
                "p",
                &err_about
            )
            .await
            .sent
    );
    assert!(
        !bad_disp
            .send_telegram("123", "hi", None, &err_about)
            .await
            .sent
    );

    // Incomplete WhatsApp & missing Telegram credentials (GlobalConfig exists with NULLs)
    let tl_inc = seed_timeline(&pool, ok_proj, user_id, "Sending", "inc").await?;
    let wa_inc = dispatcher
        .send_whatsapp(
            "+15551112222",
            "tpl_alert",
            "en",
            "Alert {{1}}",
            &wa_order,
            &wa_vars,
            "Alert Incident #1",
            &NotificationAbout {
                project_id: Some(ok_proj),
                user_on_call_log_timeline_id: Some(tl_inc),
                ..NotificationAbout::default()
            },
        )
        .await;
    assert!(!wa_inc.sent);
    assert!(wa_inc.status_message.contains("incomplete"));

    let tl_tg_inc = seed_timeline(&pool, ok_proj, user_id, "Sending", "tg-inc").await?;
    let tg_inc = dispatcher
        .send_telegram(
            "12345",
            "hi",
            None,
            &NotificationAbout {
                project_id: Some(ok_proj),
                user_on_call_log_timeline_id: Some(tl_tg_inc),
                ..NotificationAbout::default()
            },
        )
        .await;
    assert!(!tg_inc.sent);
    assert!(tg_inc.status_message.contains("not configured"));

    // No GlobalConfig row at all -> "WhatsApp is not configured." & "Telegram bot token is not configured."
    sqlx::query(r#"DELETE FROM "GlobalConfig" WHERE "_id" = $1"#)
        .bind(GLOBAL_CONFIG_ID)
        .execute(&pool)
        .await?;
    assert!(dispatcher
        .send_whatsapp(
            "+15551112222",
            "tpl",
            "en",
            "b",
            &[],
            &HashMap::new(),
            "p",
            &NotificationAbout {
                project_id: Some(ok_proj),
                ..NotificationAbout::default()
            },
        )
        .await
        .status_message
        .contains("not configured"));
    assert!(dispatcher
        .send_telegram(
            "12345",
            "hi",
            None,
            &NotificationAbout {
                project_id: Some(ok_proj),
                ..NotificationAbout::default()
            },
        )
        .await
        .status_message
        .contains("not configured"));

    // Seed valid WhatsApp + failing Telegram, then failing WhatsApp
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" (
               "_id", "createdAt", "updatedAt", "version",
               "metaWhatsAppAccessToken", "metaWhatsAppPhoneNumberId",
               "telegramBotToken", "telegramBotUsername"
           ) VALUES ($1, NOW(), NOW(), 1, 'wa-tok', 'PHONE_OK', 'tg-fail', 'ou_bot')"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .execute(&pool)
    .await?;
    let tl_wa_ok = seed_timeline(&pool, ok_proj, user_id, "Sending", "wa-ok").await?;
    let wa_ok = dispatcher
        .send_whatsapp(
            "+15551112222",
            "tpl_alert",
            "en",
            "Alert {{1}}",
            &wa_order,
            &wa_vars,
            "Alert Incident #1",
            &NotificationAbout {
                project_id: Some(ok_proj),
                user_on_call_log_timeline_id: Some(tl_wa_ok),
                ..NotificationAbout::default()
            },
        )
        .await;
    assert!(wa_ok.sent);
    assert_eq!(wa_ok.cost_cents, 15);

    let tl_tg_err = seed_timeline(&pool, ok_proj, user_id, "Sending", "tg-err").await?;
    let tg_err = dispatcher
        .send_telegram(
            "12345",
            "boom",
            Some("HTML"),
            &NotificationAbout {
                project_id: Some(ok_proj),
                user_on_call_log_timeline_id: Some(tl_tg_err),
                ..NotificationAbout::default()
            },
        )
        .await;
    assert!(!tg_err.sent);

    sqlx::query(
        r#"UPDATE "GlobalConfig" SET "metaWhatsAppPhoneNumberId" = 'FAIL_PHONE' WHERE "_id" = $1"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .execute(&pool)
    .await?;
    let tl_wa_err = seed_timeline(&pool, ok_proj, user_id, "Sending", "wa-err").await?;
    let wa_err = dispatcher
        .send_whatsapp(
            "+15551112222",
            "tpl_alert",
            "en",
            "Alert {{1}}",
            &wa_order,
            &wa_vars,
            "Alert Incident #1",
            &NotificationAbout {
                project_id: Some(ok_proj),
                user_on_call_log_timeline_id: Some(tl_wa_err),
                ..NotificationAbout::default()
            },
        )
        .await;
    assert!(!wa_err.sent);

    // 3. CustomChannel page (inactive Community vs active Enterprise) + Webhook (200 long body, 500, 400, bad URL)
    let tl_cc_off = seed_timeline(&pool, ok_proj, user_id, "Sending", "cc-off").await?;
    let cc_off = dispatcher
        .send_custom_channel_page(
            &format!("http://{addr}/webhook-ok"),
            None,
            Some("oncall"),
            &json!({"k": "v"}),
            &NotificationAbout {
                project_id: Some(ok_proj),
                user_on_call_log_timeline_id: Some(tl_cc_off),
                ..NotificationAbout::default()
            },
        )
        .await;
    assert!(!cc_off.sent);
    assert_eq!(cc_off.status_message, CUSTOM_CHANNEL_NOT_ACTIVE_MESSAGE);

    let ent_dispatcher = dispatcher
        .clone()
        .with_enterprise_features(Arc::new(AllEnterpriseFeatures));
    let tl_cc_on = seed_timeline(&pool, ok_proj, user_id, "Sending", "cc-on").await?;
    let cc_on = ent_dispatcher
        .send_custom_channel_page(
            &format!("http://{addr}/webhook-ok"),
            Some("hook-sec"),
            Some("oncall"),
            &json!({"big": "z".repeat(2500)}),
            &NotificationAbout {
                project_id: Some(ok_proj),
                user_on_call_log_timeline_id: Some(tl_cc_on),
                ..NotificationAbout::default()
            },
        )
        .await;
    assert!(cc_on.sent);

    for bad_target in [
        format!("http://{addr}/webhook-500"),
        format!("http://{addr}/webhook-400"),
        "not-a-valid-url".to_string(),
    ] {
        let out = dispatcher
            .send_webhook(
                &bad_target,
                None,
                None,
                &json!({"a": 1}),
                &NotificationAbout {
                    project_id: Some(ok_proj),
                    ..NotificationAbout::default()
                },
            )
            .await;
        assert!(!out.sent);
    }

    // 4. Email: no mail service & failing mail service
    let no_mail_disp = ChannelDispatcher::new(pool.clone(), None, &env, false, "https://ou.test");
    let tl_em1 = seed_timeline(&pool, ok_proj, user_id, "Sending", "em1").await?;
    let em_none = no_mail_disp
        .send_email(
            "a@example.com",
            EmailEnvelope::default(),
            &NotificationAbout {
                project_id: Some(ok_proj),
                user_on_call_log_timeline_id: Some(tl_em1),
                ..NotificationAbout::default()
            },
            None,
        )
        .await;
    assert!(!em_none.sent);
    assert!(em_none.status_message.contains("not configured"));

    let tl_em2 = seed_timeline(&pool, ok_proj, user_id, "Sending", "em2").await?;
    let em_fail = dispatcher
        .send_email(
            "a@example.com",
            EmailEnvelope {
                subject: "Subj".to_string(),
                is_subject_literal: true,
                body: Some("<p>Hi</p>".to_string()),
                ..EmailEnvelope::default()
            },
            &NotificationAbout {
                project_id: Some(ok_proj),
                user_on_call_log_timeline_id: Some(tl_em2),
                ..NotificationAbout::default()
            },
            None,
        )
        .await;
    assert!(!em_fail.sent);

    server.abort();
    Ok(())
}

#[tokio::test]
async fn live_workspace_dms_slack_teams_mattermost_and_live_messages(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_telephony_and_chat_router()).await;
    });

    let user_id = Uuid::parse_str(
        &seed_row(
            &pool,
            "",
            "User",
            json!({ "email": "ws@example.com", "name": "WS User" }),
        )
        .await?,
    )?;
    let proj_id =
        Uuid::parse_str(&seed_row(&pool, "", "Project", json!({ "name": "WsProj" })).await?)?;
    let pid_str = proj_id.to_string();

    let mut env = EnvSource::new();
    env.set("MICROSOFT_TEAMS_APP_CLIENT_ID", "teams-client-id");
    env.set("MICROSOFT_TEAMS_APP_CLIENT_SECRET", "teams-client-secret");
    let mut teams_client = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
    teams_client.sign_in_origin_override = Some(format!("http://{addr}"));
    teams_client.retry_max_attempts = 1;

    let dispatcher = ChannelDispatcher::new(pool.clone(), None, &env, false, "https://ou.test")
        .with_slack_client(SlackClient::new(format!("http://{addr}"), false))
        .with_teams_client(teams_client)
        .with_ssrf_policy(local_ssrf_policy());

    // Missing project_id & unsupported workspace type
    let no_proj = dispatcher
        .send_workspace_dm("Slack", "U1", "Title", "Hi", &NotificationAbout::default())
        .await;
    assert!(!no_proj.sent);
    assert!(no_proj.status_message.contains("Project ID"));

    let about = NotificationAbout {
        project_id: Some(proj_id),
        user_id: Some(user_id),
        ..NotificationAbout::default()
    };
    assert!(
        !dispatcher
            .send_workspace_dm("Discord", "U1", "Title", "Hi", &about)
            .await
            .sent
    );

    // Missing tokens for Slack, Teams, Mattermost
    for ws in ["Slack", "MicrosoftTeams", "Mattermost"] {
        assert!(
            !dispatcher
                .send_workspace_dm(ws, "U1", "T", "Hi", &about)
                .await
                .sent
        );
    }

    // Slack: plain DM, interactive blocks + WorkspaceLiveMessage, and failure
    seed_row(
        &pool,
        &pid_str,
        "WorkspaceProjectAuthToken",
        json!({
            "workspaceType": "Slack",
            "authToken": "xoxb-ok-slack",
            "workspaceProjectId": "T_TEAM_1",
            "miscData": {}
        }),
    )
    .await?;
    let tl_sl = seed_timeline(&pool, proj_id, user_id, "Sending", "sl").await?;
    assert!(
        dispatcher
            .send_workspace_dm(
                "Slack",
                "U_SL_1",
                "Title",
                "Hello Slack",
                &NotificationAbout {
                    project_id: Some(proj_id),
                    user_id: Some(user_id),
                    user_on_call_log_timeline_id: Some(tl_sl),
                    ..NotificationAbout::default()
                },
            )
            .await
            .sent
    );

    let dm_blocks = WorkspaceDirectMessageBlocks {
        slack_blocks: vec![
            json!({"type": "section", "text": {"type": "mrkdwn", "text": "Approve?"}}),
        ],
        teams_card: json!({"type": "AdaptiveCard", "version": "1.4", "body": []}),
        notification_text: "Approve playbook step".to_string(),
        live_message_key: Some("playbook-approval-1".to_string()),
        content_hash: Some("hash-1".to_string()),
    };
    assert!(
        dispatcher
            .send_workspace_dm_with_blocks(
                "Slack",
                "U_SL_1",
                "Approve",
                "Approve?",
                Some(&dm_blocks),
                &about
            )
            .await
            .sent
    );

    // Slack failure path
    sqlx::query(
        r#"UPDATE "WorkspaceProjectAuthToken" SET "authToken" = 'xoxb-fail-slack'
           WHERE "projectId" = $1 AND "workspaceType" = 'Slack'"#,
    )
    .bind(proj_id)
    .execute(&pool)
    .await?;
    assert!(
        !dispatcher
            .send_workspace_dm("Slack", "U_SL_1", "T", "Hi", &about)
            .await
            .sent
    );

    // MicrosoftTeams: app token exchange + create_personal_conversation + send_proactive_card
    seed_row(
        &pool,
        &pid_str,
        "WorkspaceProjectAuthToken",
        json!({
            "workspaceType": "MicrosoftTeams",
            "authToken": "raw-teams-tok",
            "workspaceProjectId": "TEAM_MS_1",
            "miscData": {
                "serviceUrl": format!("http://{addr}"),
                "tenantId": "tenant-1"
            }
        }),
    )
    .await?;
    assert!(
        dispatcher
            .send_workspace_dm(
                "MicrosoftTeams",
                "29:user-1",
                "Title",
                "Hello Teams",
                &about
            )
            .await
            .sent
    );

    // Captured personalConversationId + dm_blocks -> writes WorkspaceLiveMessage (destinationType = 'Chat')
    seed_row(
        &pool,
        &pid_str,
        "WorkspaceUserAuthToken",
        json!({
            "userId": user_id,
            "workspaceType": "MicrosoftTeams",
            "workspaceUserId": "29:user-1",
            "authToken": "user-tok",
            "miscData": { "personalConversationId": "19:captured-conv" }
        }),
    )
    .await?;
    assert!(
        dispatcher
            .send_workspace_dm_with_blocks(
                "MicrosoftTeams",
                "29:user-1",
                "Approve",
                "Approve?",
                Some(&dm_blocks),
                &about,
            )
            .await
            .sent
    );

    let live_cnt: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "WorkspaceLiveMessage" WHERE "projectId" = $1"#)
            .bind(proj_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(live_cnt, 2);

    // Mattermost: incomplete -> error; valid JSON without botUserId -> /users/me + /channels/direct + /posts; failure paths
    seed_row(
        &pool,
        &pid_str,
        "WorkspaceProjectAuthToken",
        json!({
            "workspaceType": "Mattermost",
            "workspaceProjectId": "MM_TEAM_1",
            "authToken": "plain-tok-only",
            "miscData": {}
        }),
    )
    .await?;
    assert!(
        !dispatcher
            .send_workspace_dm("Mattermost", "mm-user-1", "T", "Hi", &about)
            .await
            .sent
    );

    let mm_ok = json!({
        "serverUrl": format!("http://{addr}"),
        "accessToken": "mm-ok-tok"
    })
    .to_string();
    sqlx::query(
        r#"UPDATE "WorkspaceProjectAuthToken" SET "authToken" = $2
           WHERE "projectId" = $1 AND "workspaceType" = 'Mattermost'"#,
    )
    .bind(proj_id)
    .bind(&mm_ok)
    .execute(&pool)
    .await?;
    assert!(
        dispatcher
            .send_workspace_dm("Mattermost", "mm-user-1", "T", "Hello MM", &about)
            .await
            .sent
    );

    for bad_tok in ["mm-fail-dm", "mm-no-id-dm", "mm-fail-post"] {
        let mm_bad = json!({
            "serverUrl": format!("http://{addr}"),
            "accessToken": bad_tok,
            "botUserId": "mm-bot-1"
        })
        .to_string();
        sqlx::query(
            r#"UPDATE "WorkspaceProjectAuthToken" SET "authToken" = $2
               WHERE "projectId" = $1 AND "workspaceType" = 'Mattermost'"#,
        )
        .bind(proj_id)
        .bind(&mm_bad)
        .execute(&pool)
        .await?;
        assert!(
            !dispatcher
                .send_workspace_dm("Mattermost", "mm-user-1", "T", "Fail MM", &about)
                .await
                .sent
        );
    }

    // Strict SSRF policy rejects loopback Mattermost server URL
    let strict_disp = dispatcher.with_ssrf_policy(SsrfPolicy::default());
    let mm_ssrf = strict_disp
        .send_workspace_dm("Mattermost", "mm-user-1", "T", "Blocked", &about)
        .await;
    assert!(!mm_ssrf.sent);
    assert!(mm_ssrf.status_message.contains("refused"));

    server.abort();
    Ok(())
}

#[tokio::test]
async fn live_user_notification_service_all_channels_settings_and_records(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_telephony_and_chat_router()).await;
    });

    // GlobalConfig for WhatsApp + Telegram
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" (
               "_id", "createdAt", "updatedAt", "version",
               "metaWhatsAppAccessToken", "metaWhatsAppPhoneNumberId",
               "telegramBotToken", "telegramBotUsername"
           ) VALUES ($1, NOW(), NOW(), 1, 'wa-tok', 'PHONE_OK', 'tg-ok', 'ou_bot')
           ON CONFLICT ("_id") DO UPDATE
           SET "metaWhatsAppAccessToken" = EXCLUDED."metaWhatsAppAccessToken",
               "metaWhatsAppPhoneNumberId" = EXCLUDED."metaWhatsAppPhoneNumberId",
               "telegramBotToken" = EXCLUDED."telegramBotToken",
               "telegramBotUsername" = EXCLUDED."telegramBotUsername""#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .execute(&pool)
    .await?;

    let user_id = Uuid::parse_str(
        &seed_row(
            &pool,
            "",
            "User",
            json!({ "email": "svc@example.com", "name": "Svc User" }),
        )
        .await?,
    )?;
    let other_user_id = Uuid::parse_str(
        &seed_row(
            &pool,
            "",
            "User",
            json!({ "email": "assigner@example.com", "name": "Assigner" }),
        )
        .await?,
    )?;
    let proj_id = Uuid::parse_str(
        &seed_row(
            &pool,
            "",
            "Project",
            json!({
                "name": "SvcProj",
                "enableSmsNotifications": true,
                "enableCallNotifications": true,
                "enableWhatsAppNotifications": true,
                "enableTelegramNotifications": true,
                "smsOrCallCurrentBalanceInUSDCents": 1000
            }),
        )
        .await?,
    )?;
    let pid_str = proj_id.to_string();
    let team_id = seed_row(&pool, &pid_str, "Team", json!({ "name": "Core" })).await?;
    seed_row(
        &pool,
        &pid_str,
        "TeamMember",
        json!({ "teamId": team_id, "userId": user_id, "hasAcceptedInvitation": true }),
    )
    .await?;

    // Test ensure_incident_sla_breached_setting (inherits from EVENT_INCIDENT_CREATED_OWNER) + idempotent + ensure_postmortem_mention_setting
    seed_row(
        &pool,
        &pid_str,
        "UserNotificationSetting",
        json!({
            "userId": user_id,
            "eventType": EVENT_INCIDENT_CREATED_OWNER,
            "alertByEmail": true,
            "alertBySMS": true,
            "alertByCall": true,
            "alertByPush": true,
            "alertByWhatsApp": true,
            "alertByTelegram": true,
            "alertByWebhook": true,
            "alertBySlack": true,
            "alertByMicrosoftTeams": true,
            "alertByMattermost": true,
            "alertByCustomChannel": true
        }),
    )
    .await?;
    UserNotificationService::ensure_incident_sla_breached_setting(&pool, proj_id, user_id).await?;
    // Second call hits `if exists { return Ok(()); }`
    UserNotificationService::ensure_incident_sla_breached_setting(&pool, proj_id, user_id).await?;
    UserNotificationService::ensure_postmortem_mention_setting(&pool, proj_id, user_id).await?;
    let sla_slack: bool = sqlx::query_scalar(
        r#"SELECT "alertBySlack" FROM "UserNotificationSetting"
           WHERE "projectId" = $1 AND "userId" = $2 AND "eventType" = $3"#,
    )
    .bind(proj_id)
    .bind(user_id)
    .bind(EVENT_INCIDENT_SLA_BREACHED)
    .fetch_one(&pool)
    .await?;
    assert!(sla_slack);

    // Seed all verified user contact methods
    seed_row(&pool, &pid_str, "UserEmail", json!({ "userId": user_id, "email": "svc@example.com", "verificationCode": "1", "isVerified": true })).await?;
    seed_row(&pool, &pid_str, "UserSMS", json!({ "userId": user_id, "phone": "+15551110001", "verificationCode": "1", "isVerified": true })).await?;
    seed_row(&pool, &pid_str, "UserCall", json!({ "userId": user_id, "phone": "+15551110002", "verificationCode": "1", "isVerified": true })).await?;
    seed_row(&pool, &pid_str, "UserPush", json!({ "userId": user_id, "deviceToken": "ExponentPushToken[svc]", "deviceType": "android", "deviceName": "Pixel", "isVerified": true })).await?;
    seed_row(&pool, &pid_str, "UserWhatsApp", json!({ "userId": user_id, "phone": "+15551110003", "verificationCode": "1", "isVerified": true })).await?;
    seed_row(&pool, &pid_str, "UserTelegram", json!({ "userId": user_id, "telegramChatId": "555111", "verificationCode": "1", "isVerified": true })).await?;
    seed_row(
        &pool,
        &pid_str,
        "UserSlack",
        json!({ "userId": user_id, "slackUserId": "U_SVC_1", "isVerified": true }),
    )
    .await?;
    seed_row(
        &pool,
        &pid_str,
        "UserMicrosoftTeams",
        json!({ "userId": user_id, "microsoftTeamsUserId": "29:svc", "isVerified": true }),
    )
    .await?;
    seed_row(
        &pool,
        &pid_str,
        "UserMattermost",
        json!({ "userId": user_id, "mattermostUserId": "mm-svc", "isVerified": true }),
    )
    .await?;
    seed_row(&pool, &pid_str, "UserWebhook", json!({ "userId": user_id, "name": "GoodHook", "webhookUrl": format!("http://{addr}/webhook-ok") })).await?;
    // Undecryptable webhook URL should be skipped cleanly with tracing::error
    seed_row(
        &pool,
        &pid_str,
        "UserWebhook",
        json!({
            "userId": user_id,
            "name": "BadHook",
            "webhookUrl": format!("{}corrupted-ciphertext", ou_crypto::ENCRYPTED_VALUE_PREFIX)
        }),
    )
    .await?;

    // Workspace tokens
    seed_row(&pool, &pid_str, "WorkspaceProjectAuthToken", json!({ "workspaceType": "Slack", "workspaceProjectId": "T_SVC", "authToken": "xoxb-svc", "miscData": {} })).await?;
    seed_row(&pool, &pid_str, "WorkspaceProjectAuthToken", json!({ "workspaceType": "MicrosoftTeams", "workspaceProjectId": "MS_SVC", "authToken": "teams-svc-tok", "miscData": { "serviceUrl": format!("http://{addr}") } })).await?;
    seed_row(&pool, &pid_str, "WorkspaceProjectAuthToken", json!({ "workspaceType": "Mattermost", "workspaceProjectId": "MM_SVC", "authToken": json!({ "serverUrl": format!("http://{addr}"), "accessToken": "mm-svc-tok", "botUserId": "mm-bot-1" }).to_string(), "miscData": {} })).await?;

    // Custom notification channels: HTTP (enabled) + MQTT (exercises custom_channel_config_from_row MQTT parsing)
    seed_row(
        &pool,
        &pid_str,
        "CustomNotificationChannel",
        json!({
            "name": "HttpChan",
            "transport": "http",
            "webhookUrl": format!("http://{addr}/custom-channel"),
            "secret": "http-chan-sec",
            "isEnabled": true
        }),
    )
    .await?;
    let mqtt_id = seed_row(
        &pool,
        &pid_str,
        "CustomNotificationChannel",
        json!({
            "name": "MqttChan",
            "transport": "mqtt",
            "secret": "mqtt-chan-sec",
            "mqttBrokerUrl": "mqtt://127.0.0.1:1",
            "mqttTopicTemplate": "oneuptime/{{event}}",
            "mqttQos": 1,
            "mqttRetain": true,
            "mqttClientIdPrefix": "ou-test",
            "mqttUsername": "u",
            "mqttPassword": "p",
            "isEnabled": false
        }),
    )
    .await?;

    // Seed Incident, Alert, IncidentEpisode, AlertEpisode to exercise all 4 load_personal_webhook_record branches
    let inc_sev = seed_row(
        &pool,
        &pid_str,
        "IncidentSeverity",
        json!({ "name": "Sev1", "color": "#ff0000", "order": 1 }),
    )
    .await?;
    let inc_state = seed_row(
        &pool,
        &pid_str,
        "IncidentState",
        json!({ "name": "Investigating", "color": "#ffaa00", "order": 1 }),
    )
    .await?;
    let inc_id = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "Incident",
            json!({
                "title": "API Down",
                "description": "500s",
                "incidentNumber": 42,
                "incidentNumberWithPrefix": "INC-42",
                "incidentSeverityId": inc_sev,
                "currentIncidentStateId": inc_state
            }),
        )
        .await?,
    )?;
    let alrt_sev = seed_row(
        &pool,
        &pid_str,
        "AlertSeverity",
        json!({ "name": "High", "color": "#ff0000", "order": 1 }),
    )
    .await?;
    let alrt_state = seed_row(
        &pool,
        &pid_str,
        "AlertState",
        json!({ "name": "Firing", "color": "#ffaa00", "order": 1 }),
    )
    .await?;
    let alrt_id = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "Alert",
            json!({
                "title": "CPU High",
                "description": "99%",
                "alertNumber": 7,
                "alertNumberWithPrefix": "ALT-7",
                "alertSeverityId": alrt_sev,
                "currentAlertStateId": alrt_state
            }),
        )
        .await?,
    )?;
    let inc_ep_id = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "IncidentEpisode",
            json!({
                "title": "Checkout Outage",
                "description": "Episode desc",
                "episodeNumber": 3,
                "episodeNumberWithPrefix": "IE-3",
                "incidentSeverityId": inc_sev,
                "currentIncidentStateId": inc_state
            }),
        )
        .await?,
    )?;
    let alrt_ep_id = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "AlertEpisode",
            json!({
                "title": "DB Spikes",
                "description": "Alert ep",
                "episodeNumber": 9,
                "episodeNumberWithPrefix": "AE-9",
                "alertSeverityId": alrt_sev,
                "currentAlertStateId": alrt_state
            }),
        )
        .await?,
    )?;

    // Exercise from_executor_deps + dispatcher() + custom_channel_config_from_row MQTT parsing
    let deps = test_deps(pool.clone());
    let svc_from_deps = UserNotificationService::from_executor_deps(&deps);
    let _ = svc_from_deps.dispatcher();
    let mqtt_row = sqlx::query(
        r#"SELECT "_id", "name", "webhookUrl", "secret", "transport", "deliveryHealth",
                  "mqttBrokerUrl", "mqttTopicTemplate", "mqttQos", "mqttRetain",
                  "mqttClientIdPrefix", "mqttUsername", "mqttPassword",
                  "mqttCaCertPem", "mqttClientCertPem", "mqttClientKeyPem"
           FROM "CustomNotificationChannel" WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&mqtt_id)?)
    .fetch_one(&pool)
    .await?;
    let parsed_mqtt = svc_from_deps
        .dispatcher()
        .custom_channel_config_from_row(Uuid::parse_str(&mqtt_id)?, &mqtt_row);
    assert_eq!(parsed_mqtt.transport, "mqtt");
    assert!(parsed_mqtt.mqtt.is_some());

    let (mail_svc, sent_emails) = capture_mail_service(&pool, false);
    let mut env = EnvSource::new();
    env.set("GLOBAL_TWILIO_ACCOUNT_SID", "AC_SVC");
    env.set("GLOBAL_TWILIO_AUTH_TOKEN", "tok_svc");
    env.set("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER", "+15550001111");
    let teams_client = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
    let dispatcher =
        ChannelDispatcher::new(pool.clone(), Some(mail_svc), &env, false, "https://ou.test")
            .with_twilio_base_url(format!("http://{addr}"))
            .with_expo_push_client(ExpoPushClient::new(
                format!("http://{addr}/push/send"),
                format!("http://{addr}/push/receipts"),
                None,
            ))
            .with_whatsapp_client(WhatsAppClient::new(format!("http://{addr}")))
            .with_telegram_client(TelegramClient::new(format!("http://{addr}")))
            .with_slack_client(SlackClient::new(format!("http://{addr}"), false))
            .with_teams_client(teams_client)
            .with_enterprise_features(Arc::new(AllEnterpriseFeatures))
            .with_ssrf_policy(local_ssrf_policy());

    let svc = UserNotificationService::new(dispatcher);
    let mut base_req = SendUserNotificationRequest {
        project_id: proj_id,
        user_id,
        event_type: EVENT_INCIDENT_SLA_BREACHED.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject: "SLA Breached".to_string(),
            is_subject_literal: true,
            body: Some("<p>Body</p>".to_string()),
            ..EmailEnvelope::default()
        },
        sms_message: "SLA breached".to_string(),
        call_message: "SLA breached".to_string(),
        push_title: "SLA Breached".to_string(),
        push_body: "Check now".to_string(),
        push_url: Some("https://ou.test/inc".to_string()),
        whatsapp: Some(UserWhatsAppPayload {
            template_key: "oneuptime_incident_reminder_owner_notification".to_string(),
            body_template: "Reminder {{1}}".to_string(),
            var_order: vec!["1".to_string()],
            vars: HashMap::from([("1".to_string(), "INC-42".to_string())]),
            preview_text: "Reminder INC-42".to_string(),
        }),
        telegram_html: None,
        workspace_markdown: None,
        about: NotificationAbout {
            project_id: Some(proj_id),
            user_id: Some(user_id),
            incident_id: Some(inc_id),
            security_case_id: Some(Uuid::new_v4()),
            ..NotificationAbout::default()
        },
    };

    // Send with attachments (all 11 deliveries: Email, SMS, Call, Push, WhatsApp, Telegram, Slack, Teams, Mattermost, Webhook, CustomChannel)
    let attachment = EmailFileAttachment {
        file_name: "report.csv".to_string(),
        mime_type: "text/csv".to_string(),
        base64: "YSxiCjEsMgo=".to_string(),
    };
    let all_res = svc
        .send_user_notification_with_attachments(&base_req, &[attachment])
        .await?;
    assert!(all_res.setting_found);
    assert_eq!(all_res.attempted, 11);
    assert_eq!(all_res.succeeded, 11);
    assert_eq!(all_res.failed, 0);

    // Send at_once with Alert, IncidentEpisode, AlertEpisode to cover all load_personal_webhook_record branches
    for about_case in [
        NotificationAbout {
            alert_id: Some(alrt_id),
            ..NotificationAbout::default()
        },
        NotificationAbout {
            incident_episode_id: Some(inc_ep_id),
            ..NotificationAbout::default()
        },
        NotificationAbout {
            alert_episode_id: Some(alrt_ep_id),
            ..NotificationAbout::default()
        },
    ] {
        let mut r = base_req.clone();
        r.channels = NotificationChannelsScope::AllButChat;
        r.about = about_case;
        let out = svc.send_user_notification_at_once(&r).await?;
        assert!(out.setting_found);
        assert_eq!(out.succeeded, 8);
    }

    // ChatOnly with empty subject fallback
    base_req.channels = NotificationChannelsScope::ChatOnly;
    base_req.email_envelope.subject = "   ".to_string();
    let chat_res = svc.send_user_notification(&base_req).await?;
    assert_eq!(chat_res.attempted, 3);
    assert_eq!(chat_res.succeeded, 3);

    // send_exception_assigned_notification: self-assignment skip + real send with blank type & message
    let exc_id = Uuid::new_v4();
    let self_skip = svc
        .send_exception_assigned_notification(&ExceptionAssignmentNotice {
            project_id: proj_id,
            exception_id: exc_id,
            recipient_user_id: user_id,
            assigned_by_user_id: Some(user_id),
            assigned_by_name: Some("Self"),
            exception_type: "TypeError",
            exception_message: "oops",
            service_name: Some("api"),
        })
        .await?;
    assert!(!self_skip.setting_found);
    assert_eq!(self_skip.attempted, 0);

    let before_emails = sent_emails.lock().await.len();
    let exc_res = svc
        .send_exception_assigned_notification(&ExceptionAssignmentNotice {
            project_id: proj_id,
            exception_id: exc_id,
            recipient_user_id: user_id,
            assigned_by_user_id: Some(other_user_id),
            assigned_by_name: None,
            exception_type: "   ",
            exception_message: "",
            service_name: None,
        })
        .await?;
    assert!(exc_res.setting_found);
    assert_eq!(exc_res.succeeded, 1);
    assert_eq!(sent_emails.lock().await.len(), before_emails + 1);

    server.abort();
    Ok(())
}

/// Where a name is found that no DNS server knows.
#[derive(Debug)]
struct FoundAt(IpAddr);

#[async_trait::async_trait]
impl HostResolver for FoundAt {
    async fn resolve(&self, _host: &str) -> Result<Vec<IpAddr>, String> {
        Ok(vec![self.0])
    }
}

#[tokio::test]
async fn a_message_to_a_person_on_call_goes_through_a_proxy_named_by_its_host_name(
) -> Result<(), TestError> {
    if is_behind_a_proxy() {
        let env = EnvSource::new();
        let found = FoundAt(IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)));
        let dispatcher = ChannelDispatcher::new(unreachable_pg_pool()?, None, &env, false, "")
            .with_host_resolver(Arc::new(found));
        let base = "http://chat.example.com";
        let client = dispatcher.pinned_client_for(base).await?;
        client.post(format!("{base}/api/v4/posts")).send().await?;
        return Ok(());
    }
    let asked = run_behind_a_proxy(
        "user_notifications::tests::a_message_to_a_person_on_call_goes_through_a_proxy_named_by_its_host_name",
        "",
    )
    .await?;
    assert_eq!(asked, ["POST http://chat.example.com/api/v4/posts"]);
    Ok(())
}
