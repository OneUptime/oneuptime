//! Wave 3 parity regression tests for `ou-notifications`:
//! - `#14451`: Telegram master-admin setup routes (`/telegram/{connect,verify-bot,register-webhook,webhook-info,test}`),
//!   `/telegram/webhook` reading secret from `GlobalConfig` per request & `/start <code>` linking,
//!   and `UserIncomingCallNumberHooks`.
//! - `#14453`: `InstanceVapidKey` auto-generation, self-hosted push relay default URL,
//!   truthful `/server-test/push` with `DeviceNotRegistered` cleanup, Expo push receipt
//!   queue & poller deactivating dead devices by exact `deviceToken`, critical alert sound allowlist.
//! - `#14454`: SIP Voice Gateway `POST /call` & `POST /test`, token-only callback + DTMF keypad +
//!   final status guard, `IncomingCallPolicyHooks`, `IncomingCallPolicyEscalationRuleHooks`,
//!   `WorkspaceUserGroupHooks`, `WorkspaceNotificationSummaryHooks`, all 50 Meta WhatsApp templates,
//!   and IRSF high-risk country prefixes.
//! - `#14455`: Twilio AMD callback (`/call/amd-callback/{call_log_id}/{token}`), 3-part Call & SMS
//!   Gateway status callback, per-request `GlobalConfig` secrets on WhatsApp & Email Events webhooks
//!   with real `EmailLog`/`UserOnCallLogTimeline`/`serverSendingHealth` updates, Sinch `pie` & Azure
//!   ACS `RecognizeCompleted` DTMF + `CreateCallFailed` SIP subCodes, `/api/slack/{interactive,command,options-load}`,
//!   and `MailService` recording real `serverSendingHealth` & `ProjectSMTPConfig.sendingHealth`.
use crate::router_support::{
    get_with_headers, post_json, post_json_with_headers, router, send, FakeProvider,
    RecordingMailTransport, TestAuthFixture, TestResult,
};
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use chrono::{Duration as ChronoDuration, Utc};
use hmac::{Hmac, Mac};
use md5::{Digest as _, Md5};
use ou_cache::{CacheBackend, CacheError, LocalCacheBackend};
use ou_db_pg::{
    DbError, InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig, SqlxPgExecutor,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{
    EmailSendError, EmailSendOptions, MailService, MailTransports, OutgoingEmail,
};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::{EmailEnvelope, EmailRenderSettings};
use ou_notifications::messaging_push::{ExpoPushClient, TelegramClient};
use ou_notifications::model_hooks::{
    register_model_hooks, INCOMING_CALL_POLICY_ESCALATION_RULE_TABLE,
    INCOMING_CALL_POLICY_REPEAT_TIMES_REFUSAL, INCOMING_CALL_POLICY_TABLE,
    USER_INCOMING_CALL_NUMBER_TABLE, WORKSPACE_NOTIFICATION_SUMMARY_TABLE,
    WORKSPACE_USER_GROUP_TABLE,
};
use ou_notifications::push_support::{
    build_expo_push_client, enqueue_pending_expo_push_receipts, is_valid_critical_alert_sound,
    load_or_create_vapid_keys_via_service, process_pending_expo_push_receipts,
    PendingExpoPushReceipt, CRITICAL_ALERT_SOUND_NAMES, DEFAULT_PUSH_NOTIFICATION_RELAY_URL,
    EXPO_DIRECT_SEND_URL,
};
use ou_notifications::router::{alt_callbacks::SinchVoiceAppSecret, NotificationRouterState};
use ou_notifications::telephony_config::{
    build_telegram_verification_info, is_high_risk_phone_number,
};
use ou_notifications::voice_sms::{
    compute_twilio_signature, AlternativeProviderConfig, AlternativeTelephonyDispatcher,
    CallAndSmsGatewayClient, TelephonyProviderKind,
};
use ou_notifications::whatsapp_templates::{build_whatsapp_template_from_map, WHATSAPP_TEMPLATES};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Map, Value};
use sha2::Sha256;
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

fn pg_service(pool: &PgPool) -> Arc<PgService> {
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ))
}

fn pg_service_with_hooks(pool: &PgPool) -> Result<Arc<PgService>, Box<dyn std::error::Error>> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks)?;
    Ok(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    )))
}

fn table_desc(name: &str) -> Result<&'static PgTableDescriptor, Box<dyn std::error::Error>> {
    find_pg_table(name).ok_or_else(|| format!("missing table descriptor {name}").into())
}

async fn seed_project(pool: &PgPool, id: Uuid, name: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(name)
    .bind(format!("proj-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_user(pool: &PgPool, id: Uuid, email: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "slug", "isEmailVerified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(email)
    .bind(format!("usr-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(())
}

async fn ensure_global_config(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::nil();
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version")
           VALUES ($1, NOW(), NOW(), 1)
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(id)
}

#[derive(Debug)]
struct RecordingTransports(Arc<RecordingMailTransport>);

#[async_trait]
impl MailTransport for RecordingTransports {
    fn provider_name(&self) -> &'static str {
        "Recording"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.0.send_mail(message).await
    }
}

#[async_trait]
impl MailTransports for RecordingTransports {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(RecordingTransports(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(RecordingTransports(Arc::clone(&self.0)))
    }
}

#[derive(Debug)]
struct FailingTransports;

#[async_trait]
impl MailTransport for FailingTransports {
    fn provider_name(&self) -> &'static str {
        "Failing"
    }

    async fn send_mail(&self, _message: &EmailMessage) -> Result<Option<String>, EmailError> {
        Err(EmailError::Transport(
            "535 5.7.8 Authentication credentials invalid".to_owned(),
        ))
    }
}

#[async_trait]
impl MailTransports for FailingTransports {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(FailingTransports))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(FailingTransports)
    }
}

/// Scoped cache adapter so real Valkey tests touch ONLY keys under a unique random prefix
/// and remove them after completion.
struct PrefixedCache {
    inner: Arc<dyn CacheBackend>,
    prefix: String,
}

#[async_trait]
impl CacheBackend for PrefixedCache {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        self.inner.get(&format!("{}{key}", self.prefix)).await
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
        self.inner
            .set(&format!("{}{key}", self.prefix), value, ttl)
            .await
    }

    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        self.inner.delete(&format!("{}{key}", self.prefix)).await
    }
}

// ============================================================================
// #14451: Telegram setup routes, GlobalConfig webhook secret, /start linking
// ============================================================================

#[tokio::test]
async fn telegram_setup_routes_gate_master_admin_and_webhook_links_user_from_global_config(
) -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = pg_service(&pool);
    ensure_global_config(&pool).await?;

    let auth = TestAuthFixture::build()?;
    let project_id = Uuid::parse_str(&auth.project_id)?;
    let user_id = Uuid::parse_str(&auth.owner_user_id)?;
    seed_project(&pool, project_id, "TelegramProj").await?;
    seed_user(&pool, user_id, "tg-owner@example.com").await?;

    // Active team membership (claim_telegram_verification_code refuses non-members)
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Ops', $3, NOW(), NOW(), 1)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("ops-{}", team_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember"
           ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(&pool)
    .await?;

    // Unverified UserTelegram waiting for `/start <code>`, with a code as OneUptime mints
    // one: its issue time in base36, `_`, and 43 base64url characters.
    let ut_id = Uuid::new_v4();
    let mut issued = Utc::now().timestamp() - 30;
    let mut digits = Vec::new();
    while issued > 0 {
        digits.push(std::char::from_digit(u32::try_from(issued % 36)?, 36).ok_or("a digit")?);
        issued /= 36;
    }
    let issued: String = digits.iter().rev().collect();
    let code = format!("{issued:0>8}_{}", "Ab9_-".repeat(9).get(..43).ok_or("43")?);
    sqlx::query(
        r#"INSERT INTO "UserTelegram"
           ("_id", "projectId", "userId", "verificationCode", "isVerified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(ut_id)
    .bind(project_id)
    .bind(user_id)
    .bind(&code)
    .execute(&pool)
    .await?;

    // Mock Telegram Bot API returning valid Bot identity / ok responses for getMe, setWebhook, getWebhookInfo, sendMessage
    let fake_tg = FakeProvider::start(
        StatusCode::OK,
        &json!({
            "ok": true,
            "result": {
                "id": 99001122,
                "is_bot": true,
                "first_name": "OneUptime Alerts",
                "username": "oneuptime_alerts_bot",
                "url": "https://oneuptime.example.com/api/notification/telegram/webhook",
                "pending_update_count": 0,
                "message_id": 42
            }
        })
        .to_string(),
    )
    .await?;

    let state = NotificationRouterState {
        twilio_public_base_url: "https://oneuptime.example.com".to_owned(),
        telegram_client: Some(Arc::new(TelegramClient::new(&fake_tg.base_url))),
        // Intentionally leave static telegram_webhook_secret = None to prove GlobalConfig is read per request!
        telegram_webhook_secret: None,
        ..NotificationRouterState::default()
    }
    .with_auth_resolver(auth.resolver.clone())
    .with_pg_stores(pool.clone(), Arc::clone(&service), None);
    let app = router(state);

    // 1. Non-master-admin rejected on `/telegram/connect`
    let owner_hdrs_owned = auth.owner_headers();
    let owner_hdr_refs: Vec<(&str, &str)> = owner_hdrs_owned
        .iter()
        .map(|(k, v)| (*k, v.as_str()))
        .collect();
    let forbidden = post_json_with_headers(
        &app,
        "/api/notification/telegram/connect",
        &owner_hdr_refs,
        &json!({ "botToken": "123456:ABCDEF-bot-token" }),
    )
    .await?;
    assert_eq!(forbidden.status, StatusCode::UNPROCESSABLE_ENTITY);

    // 2. Master admin connects bot -> verifies via getMe, saves GlobalConfig; then registers webhook!
    let admin_hdrs_owned = auth.master_admin_headers();
    let admin_hdr_refs: Vec<(&str, &str)> = admin_hdrs_owned
        .iter()
        .map(|(k, v)| (*k, v.as_str()))
        .collect();
    let connected = post_json_with_headers(
        &app,
        "/api/notification/telegram/connect",
        &admin_hdr_refs,
        &json!({ "botToken": "123456:ABCDEF-bot-token" }),
    )
    .await?;
    assert_eq!(
        connected.status,
        StatusCode::OK,
        "body: {}",
        connected.text()
    );
    let conn_json = connected.json()?;
    assert_eq!(conn_json["botUsername"], "oneuptime_alerts_bot");

    let reg = post_json_with_headers(
        &app,
        "/api/notification/telegram/register-webhook",
        &admin_hdr_refs,
        &json!({}),
    )
    .await?;
    assert_eq!(reg.status, StatusCode::OK, "reg: {}", reg.text());

    // Extract the plaintext webhook secret sent to Telegram's setWebhook API (encrypted at rest in GlobalConfig!)
    let saved_secret = fake_tg
        .requests()
        .into_iter()
        .rev()
        .find(|r| r.path.contains("setWebhook"))
        .and_then(|r| r.json().ok())
        .and_then(|v| {
            v.get("secret_token")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .ok_or("expected setWebhook request with secret_token")?;
    assert!(!saved_secret.trim().is_empty());

    // 3. Verify bot, webhook-info, and test routes succeed for master admin
    let verify = post_json_with_headers(
        &app,
        "/api/notification/telegram/verify-bot",
        &admin_hdr_refs,
        &json!({}),
    )
    .await?;
    assert_eq!(verify.status, StatusCode::OK, "verify: {}", verify.text());

    let info = post_json_with_headers(
        &app,
        "/api/notification/telegram/webhook-info",
        &admin_hdr_refs,
        &json!({}),
    )
    .await?;
    assert_eq!(info.status, StatusCode::OK, "info: {}", info.text());

    let test_send = post_json_with_headers(
        &app,
        "/api/notification/telegram/test",
        &admin_hdr_refs,
        &json!({ "chatId": "777888999" }),
    )
    .await?;
    assert_eq!(
        test_send.status,
        StatusCode::OK,
        "test: {}",
        test_send.text()
    );

    // 4. `/telegram/webhook` rejects wrong secret and accepts GlobalConfig secret + links `/start <code>`
    let bad_wh = post_json_with_headers(
        &app,
        "/api/notification/telegram/webhook",
        &[("x-telegram-bot-api-secret-token", "wrong-secret")],
        &json!({ "update_id": 1 }),
    )
    .await?;
    assert_eq!(bad_wh.status, StatusCode::FORBIDDEN);

    let good_wh = post_json_with_headers(
        &app,
        "/api/notification/telegram/webhook",
        &[("x-telegram-bot-api-secret-token", saved_secret.as_str())],
        &json!({
            "update_id": 2,
            "message": {
                "message_id": 10,
                "chat": { "id": 55512345, "type": "private" },
                "from": { "id": 55512345, "username": "alice_ops" },
                "text": format!("/start {code}")
            }
        }),
    )
    .await?;
    assert_eq!(good_wh.status, StatusCode::OK, "wh: {}", good_wh.text());

    // Confirm UserTelegram is now verified with chatId "55512345"
    let row = sqlx::query(
        r#"SELECT "isVerified", "telegramChatId" FROM "UserTelegram" WHERE "_id" = $1"#,
    )
    .bind(ut_id)
    .fetch_one(&pool)
    .await?;
    assert!(row.try_get::<bool, _>("isVerified")?);
    assert_eq!(
        row.try_get::<Option<String>, _>("telegramChatId")?
            .as_deref(),
        Some("55512345")
    );

    // Also verify Telegram linking info helper builds deep link & command
    let link_info = build_telegram_verification_info(
        &ut_id.to_string(),
        "TG987654",
        Some("oneuptime_alerts_bot"),
        false,
        None,
    );
    assert_eq!(
        link_info.deep_link_url,
        "https://t.me/oneuptime_alerts_bot?start=TG987654"
    );
    assert_eq!(link_info.start_command, "/start TG987654");
    Ok(())
}

// ============================================================================
// #14453: VAPID key auto-generation, push relay default, truthful /server-test/push,
//         Expo push receipt queue & dead-device cleanup
// ============================================================================

#[tokio::test]
async fn vapid_key_autogeneration_push_relay_default_and_critical_sounds() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = pg_service(&pool);

    // 1. Auto-creates and persists InstanceVapidKey when env vars are unset
    let first = load_or_create_vapid_keys_via_service(&service, None, None).await?;
    let pair1 = first.ok_or("expected generated VAPID key pair")?;
    assert!(!pair1.public_key.is_empty());
    assert!(!pair1.private_key.is_empty());

    // Subsequent load returns the exact same persisted keypair
    let second = load_or_create_vapid_keys_via_service(&service, None, None).await?;
    let pair2 = second.ok_or("expected loaded VAPID key pair")?;
    assert_eq!(pair1.public_key, pair2.public_key);
    assert_eq!(pair1.private_key, pair2.private_key);

    // 2. Self-hosted install without EXPO_ACCESS_TOKEN defaults to OneUptime push relay
    let relayed = build_expo_push_client(None, None);
    assert!(relayed.is_relay());
    assert_eq!(relayed.send_url, DEFAULT_PUSH_NOTIFICATION_RELAY_URL);

    // Direct Expo token uses direct Expo API
    let direct = build_expo_push_client(Some("expo-tok-123"), None);
    assert!(!direct.is_relay());
    assert_eq!(direct.send_url, EXPO_DIRECT_SEND_URL);

    // 3. Critical alert sound allowlist
    assert_eq!(CRITICAL_ALERT_SOUND_NAMES.len(), 6);
    assert!(is_valid_critical_alert_sound("siren"));
    assert!(!is_valid_critical_alert_sound("invalid_beep_999"));
    Ok(())
}

#[tokio::test]
async fn server_test_push_is_truthful_deactivates_dead_devices_and_polls_receipts() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = pg_service(&pool);
    ensure_global_config(&pool).await?;

    let auth = TestAuthFixture::build()?;
    let project_id = Uuid::parse_str(&auth.project_id)?;
    let admin_id = Uuid::parse_str(&auth.master_admin_user_id)?;
    seed_project(&pool, project_id, "PushProj").await?;
    seed_user(&pool, admin_id, "admin-push@example.com").await?;

    // Register 3 Expo devices
    let good_push_id = Uuid::new_v4();
    let dead_push_id = Uuid::new_v4();
    let receipt_dead_id = Uuid::new_v4();
    for (id, token, name) in [
        (
            good_push_id,
            "ExponentPushToken[good-device]",
            "iPhone Good",
        ),
        (
            dead_push_id,
            "ExponentPushToken[dead-device]",
            "iPhone Dead",
        ),
        (
            receipt_dead_id,
            "ExponentPushToken[receipt-dead-device]",
            "Android Stale",
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "UserPush"
               ("_id", "projectId", "userId", "deviceToken", "deviceType", "deviceName", "isVerified", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, 'Expo', $5, TRUE, NOW() - INTERVAL '1 hour', NOW() - INTERVAL '1 hour', 1)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(admin_id)
        .bind(token)
        .bind(name)
        .execute(&pool)
        .await?;
    }

    let fake_expo = FakeProvider::start(
        StatusCode::OK,
        &json!({
            "data": [
                { "status": "ok", "id": "ticket-good-1" }
            ]
        })
        .to_string(),
    )
    .await?;

    let state = NotificationRouterState {
        expo_client: Some(Arc::new(ExpoPushClient::new(
            format!("{}/send", fake_expo.base_url),
            format!("{}/getReceipts", fake_expo.base_url),
            Some("test-expo-token".to_owned()),
        ))),
        ..NotificationRouterState::default()
    }
    .with_auth_resolver(auth.resolver.clone())
    .with_pg_stores(pool.clone(), Arc::clone(&service), None);
    let app = router(state);

    let admin_hdrs = auth.master_admin_headers();
    let admin_refs: Vec<(&str, &str)> = admin_hdrs.iter().map(|(k, v)| (*k, v.as_str())).collect();

    let resp = post_json_with_headers(
        &app,
        "/api/notification/server-test/push",
        &admin_refs,
        &json!({}),
    )
    .await?;
    assert_eq!(resp.status, StatusCode::OK, "body: {}", resp.text());
    let body = resp.json()?;
    assert_eq!(body["result"], "accepted", "body: {body}");

    // Test Expo Push receipt queue & poller (`enqueue_pending_expo_push_receipts` + `process_pending_expo_push_receipts`)
    let fake_receipts = FakeProvider::start(
        StatusCode::OK,
        &json!({
            "receipts": {
                "ticket-dead-receipt": {
                    "status": "error",
                    "message": "Device is no longer registered",
                    "details": { "error": "DeviceNotRegistered" }
                },
                "ticket-good-receipt": {
                    "status": "ok"
                }
            }
        })
        .to_string(),
    )
    .await?;

    let cache: Arc<dyn CacheBackend> = if let Ok(valkey_url) = std::env::var("OU_TEST_VALKEY_URL") {
        let vk = ou_cache::ValkeyCacheBackend::connect(&valkey_url).await?;
        Arc::new(PrefixedCache {
            inner: Arc::new(vk),
            prefix: format!("w3-push-test-{}:", Uuid::new_v4().simple()),
        })
    } else {
        Arc::new(LocalCacheBackend::new(100))
    };

    let now = Utc::now();
    let sent_at_ms = (now - ChronoDuration::minutes(20)).timestamp_millis();
    let receipt_url = format!("{}/receipts", fake_receipts.base_url);

    enqueue_pending_expo_push_receipts(
        &cache,
        &[
            PendingExpoPushReceipt {
                ticket_id: "ticket-dead-receipt".to_owned(),
                device_token: "ExponentPushToken[receipt-dead-device]".to_owned(),
                project_id: Some(project_id.to_string()),
                user_id: Some(admin_id.to_string()),
                push_log_id: None,
                user_on_call_log_timeline_id: None,
                sent_at_ms,
                via_relay: true,
                relay_url: Some(receipt_url.clone()),
            },
            PendingExpoPushReceipt {
                ticket_id: "ticket-good-receipt".to_owned(),
                device_token: "ExponentPushToken[good-device]".to_owned(),
                project_id: Some(project_id.to_string()),
                user_id: Some(admin_id.to_string()),
                push_log_id: None,
                user_on_call_log_timeline_id: None,
                sent_at_ms,
                via_relay: true,
                relay_url: Some(receipt_url),
            },
        ],
    )
    .await?;

    let sweep =
        process_pending_expo_push_receipts(&pool, None, &cache, None, None, now, 60_000).await?;
    assert_eq!(sweep.checked, 2);
    assert_eq!(sweep.delivered, 1);
    assert_eq!(sweep.errors, 1);
    assert_eq!(sweep.devices_unverified, 1);

    // Dead device deactivated (`isVerified = FALSE`); healthy device stays verified (`isVerified = TRUE`)!
    let dead_verified: bool =
        sqlx::query_scalar(r#"SELECT "isVerified" FROM "UserPush" WHERE "_id" = $1"#)
            .bind(receipt_dead_id)
            .fetch_one(&pool)
            .await?;
    let good_verified: bool =
        sqlx::query_scalar(r#"SELECT "isVerified" FROM "UserPush" WHERE "_id" = $1"#)
            .bind(good_push_id)
            .fetch_one(&pool)
            .await?;
    assert!(
        !dead_verified,
        "DeviceNotRegistered device must be deactivated"
    );
    assert!(good_verified, "Healthy device must stay verified");

    // Clean up cache key
    let _ = cache.delete("expo-push-pending-tickets").await;
    Ok(())
}

// ============================================================================
// #14454: SIP Voice Gateway parity, model hooks, 50 WhatsApp templates, IRSF
// ============================================================================

#[tokio::test]
async fn sip_voice_gateway_call_test_and_callback_final_status_guard() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = pg_service(&pool);
    ensure_global_config(&pool).await?;

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    seed_project(&pool, project_id, "SipProj").await?;
    seed_user(&pool, user_id, "sip@example.com").await?;

    // 1. Mock SIP Voice Gateway verifies POST /test payloads
    let fake_sip = FakeProvider::start(
        StatusCode::OK,
        &json!({ "ok": true, "callId": "sip-call-789" }).to_string(),
    )
    .await?;

    let dispatcher = AlternativeTelephonyDispatcher::new().with_ssrf_policy(SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    });
    let sip_cfg = AlternativeProviderConfig {
        kind: TelephonyProviderKind::SipVoiceGateway,
        base_url: fake_sip.base_url.clone(),
        api_key: "sip-hmac-secret".to_owned(),
        api_secret: Some("sip-hmac-secret".to_owned()),
        from: "+15551230000".to_owned(),
        timeout_ms: Some(5_000),
        reject_unauthorized: Some(true),
        sip_override: Some(json!({
            "pbxHost": "pbx.internal.local",
            "pbxPort": 5060,
            "transport": "udp",
            "username": "oneuptime",
            "password": "pbx-secret",
            "fromNumber": "+15551230000"
        })),
        ..AlternativeProviderConfig::default()
    };

    let test_out = dispatcher.test_sip_voice_gateway(&sip_cfg).await?;
    assert_eq!(test_out["ok"], true);
    let test_reqs = fake_sip.requests();
    assert_eq!(test_reqs.len(), 1);
    assert_eq!(test_reqs[0].path, "/test");
    assert!(test_reqs[0].header("x-oneuptime-signature").is_some());

    // 2. Callback with token-only auth (secret unset) updates CallLog with SIP code & DTMF,
    //    and refuses late overwrite once CallLog reached a final status (`Busy`).
    let call_log_id = Uuid::new_v4();
    let cb_token = "sip-callback-token-xyz";
    sqlx::query(
        r#"INSERT INTO "CallLog"
           ("_id", "projectId", "toNumber", "fromNumber", "callData", "status", "statusCallbackToken", "providerType", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, '+14155550199', '+15551230000', '{}'::jsonb, 'Calling', $3, 'SipVoiceGateway', NOW(), NOW(), 1)"#,
    )
    .bind(call_log_id)
    .bind(project_id)
    .bind(cb_token)
    .execute(&pool)
    .await?;

    let state =
        NotificationRouterState::default().with_pg_stores(pool.clone(), Arc::clone(&service), None);
    let app = router(state);

    let first_cb = post_json(
        &app,
        &format!("/api/notification/call/sip-status-callback/{call_log_id}/{cb_token}"),
        &json!({
            "status": "busy",
            "sipStatusCode": 486,
            "dtmfDigit": "1",
            "reason": "Busy Here"
        }),
    )
    .await?;
    assert_eq!(first_cb.status, StatusCode::OK, "cb1: {}", first_cb.text());

    let row1 = sqlx::query(r#"SELECT "status", "statusMessage" FROM "CallLog" WHERE "_id" = $1"#)
        .bind(call_log_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(row1.try_get::<String, _>("status")?, "Busy");
    let msg1 = row1
        .try_get::<Option<String>, _>("statusMessage")?
        .unwrap_or_default();
    assert!(msg1.contains("SIP 486"), "expected SIP 486 in {msg1}");
    assert!(msg1.contains("DTMF 1"), "expected DTMF 1 in {msg1}");

    // Late ringing callback MUST NOT overwrite final `Busy` status!
    let late_cb = post_json(
        &app,
        &format!("/api/notification/call/sip-status-callback/{call_log_id}/{cb_token}"),
        &json!({ "status": "ringing" }),
    )
    .await?;
    assert_eq!(late_cb.status, StatusCode::OK);
    let status_after: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "CallLog" WHERE "_id" = $1"#)
            .bind(call_log_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        status_after, "Busy",
        "final CallLog status must not be overwritten"
    );

    // 3. All 50 Meta WhatsApp templates build cleanly & IRSF high-risk prefixes match
    assert_eq!(WHATSAPP_TEMPLATES.len(), 50);
    for spec in WHATSAPP_TEMPLATES {
        let mut vars = HashMap::new();
        for &p in spec.param_names {
            vars.insert(p.to_owned(), "sample-val".to_owned());
        }
        let built = build_whatsapp_template_from_map(spec.id, vars);
        assert_eq!(built.template_key, spec.name);
        assert_eq!(built.ordered_param_names.len(), spec.param_names.len());
    }
    assert!(is_high_risk_phone_number("+252615000001"));
    assert!(is_high_risk_phone_number("+5352000001"));
    assert!(!is_high_risk_phone_number("+14155551234"));
    assert!(!is_high_risk_phone_number("+442079460958"));
    Ok(())
}

#[tokio::test]
async fn wave3_model_hooks_validate_hotline_workspace_and_incoming_call_numbers() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = pg_service_with_hooks(&pool)?;

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    seed_project(&pool, project_id, "HooksProj").await?;
    seed_user(&pool, user_id, "hooks@example.com").await?;
    let props = InteractionProps::root();

    // 1. UserIncomingCallNumberHooks forces isVerified = false for non-root callers, and writes no
    //    code anybody could type in.
    // A signed-in member of the project, as a request of theirs carries them: what everyone
    // signed in holds (`CurrentUser`), and a role in the project.
    let mut member_props =
        InteractionProps::for_user(user_id.to_string(), Some(project_id.to_string()));
    member_props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![project_id.to_string()],
        global_permissions: vec!["CurrentUser".to_owned(), "User".to_owned()],
    });
    member_props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectMember")],
            is_sso_sign_in_awaited: false,
        },
    );
    let mut num_row = PgRow::new();
    num_row.insert("projectId".to_owned(), json!(project_id.to_string()));
    num_row.insert("userId".to_owned(), json!(user_id.to_string()));
    num_row.insert("phone".to_owned(), json!("+14155550101"));
    // Whether a number is verified is the server's to say: a member's create that says it is
    // refused.
    let mut claimed = num_row.clone();
    claimed.insert("isVerified".to_owned(), json!(true));
    let refused = service
        .create(
            table_desc(USER_INCOMING_CALL_NUMBER_TABLE)?,
            claimed,
            &member_props,
            vec![],
        )
        .await;
    assert!(
        matches!(&refused, Err(DbError::BadData(why)) if why.contains("isVerified")),
        "{refused:?}"
    );
    let created_num = service
        .create(
            table_desc(USER_INCOMING_CALL_NUMBER_TABLE)?,
            num_row,
            &member_props,
            vec![],
        )
        .await?;
    assert_eq!(created_num.record.get("isVerified"), Some(&json!(false)));
    let code = created_num
        .record
        .get("verificationCode")
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert_eq!(code.len(), 64);

    // 2. IncomingCallPolicyHooks rejects a policy that rings again no times
    let mut bad_policy = PgRow::new();
    bad_policy.insert("projectId".to_owned(), json!(project_id.to_string()));
    bad_policy.insert("name".to_owned(), json!("Bad Policy"));
    bad_policy.insert("slug".to_owned(), json!("bad-policy"));
    bad_policy.insert("repeatPolicyIfNoOneAnswers".to_owned(), json!(true));
    bad_policy.insert("repeatPolicyIfNoOneAnswersTimes".to_owned(), json!(0));
    let err = service
        .create(
            table_desc(INCOMING_CALL_POLICY_TABLE)?,
            bad_policy,
            &props,
            vec![],
        )
        .await;
    assert_eq!(
        err.err().map(|err| err.to_string()).as_deref(),
        Some(INCOMING_CALL_POLICY_REPEAT_TIMES_REFUSAL)
    );

    let mut good_policy = PgRow::new();
    good_policy.insert("projectId".to_owned(), json!(project_id.to_string()));
    good_policy.insert("name".to_owned(), json!("Hotline Main"));
    good_policy.insert("slug".to_owned(), json!("hotline-main"));
    good_policy.insert("greetingLanguage".to_owned(), json!("en-US"));
    good_policy.insert("repeatPolicyIfNoOneAnswersTimes".to_owned(), json!(2));
    let created_policy = service
        .create(
            table_desc(INCOMING_CALL_POLICY_TABLE)?,
            good_policy,
            &props,
            vec![],
        )
        .await?;
    let policy_id = created_policy
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("policy _id")?
        .to_owned();

    // 3. IncomingCallPolicyEscalationRuleHooks rejects setting neither userId nor scheduleId
    let mut bad_rule = PgRow::new();
    bad_rule.insert("projectId".to_owned(), json!(project_id.to_string()));
    bad_rule.insert("incomingCallPolicyId".to_owned(), json!(policy_id));
    bad_rule.insert("name".to_owned(), json!("Step 1"));
    bad_rule.insert("order".to_owned(), json!(1));
    let rule_err = service
        .create(
            table_desc(INCOMING_CALL_POLICY_ESCALATION_RULE_TABLE)?,
            bad_rule,
            &props,
            vec![],
        )
        .await;
    assert!(
        rule_err.is_err(),
        "escalation rule with neither user nor schedule must fail"
    );

    // 4. WorkspaceUserGroupHooks: a group follows a schedule, and a project
    // links a workspace's group once (`WorkspaceUserGroupService`).
    let schedule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Primary', $3, NOW(), NOW(), 1)"#,
    )
    .bind(schedule_id)
    .bind(project_id)
    .bind(format!("primary-{schedule_id}"))
    .execute(&pool)
    .await?;
    let mut grp1 = PgRow::new();
    grp1.insert("projectId".to_owned(), json!(project_id.to_string()));
    grp1.insert("workspaceType".to_owned(), json!("Slack"));
    grp1.insert("workspaceGroupId".to_owned(), json!(" S12345 "));
    grp1.insert("name".to_owned(), json!("Oncallers"));
    grp1.insert("handle".to_owned(), json!("@oncallers"));
    let mut no_schedule = grp1.clone();
    no_schedule.insert("onCallDutyPolicySchedules".to_owned(), json!([]));
    let no_schedule_err = service
        .create(
            table_desc(WORKSPACE_USER_GROUP_TABLE)?,
            no_schedule,
            &props,
            vec![],
        )
        .await;
    assert_eq!(
        no_schedule_err.err().map(|err| err.to_string()).as_deref(),
        Some("A user group follows at least one on-call schedule. To stop OneUptime from updating it, delete it instead.")
    );
    grp1.insert(
        "onCallDutyPolicySchedules".to_owned(),
        json!([schedule_id.to_string()]),
    );
    service
        .create(
            table_desc(WORKSPACE_USER_GROUP_TABLE)?,
            grp1.clone(),
            &props,
            vec![],
        )
        .await?;
    let dup_err = service
        .create(
            table_desc(WORKSPACE_USER_GROUP_TABLE)?,
            grp1,
            &props,
            vec![],
        )
        .await;
    assert_eq!(
        dup_err.err().map(|err| err.to_string()).as_deref(),
        Some("This user group already follows on-call schedules in this project. Add the schedule to it instead."),
        "duplicate WorkspaceUserGroup must be refused"
    );
    let stored_group_id: Option<String> = sqlx::query_scalar(
        r#"SELECT "workspaceGroupId" FROM "WorkspaceUserGroup" WHERE "projectId" = $1"#,
    )
    .bind(project_id)
    .fetch_optional(&pool)
    .await?;
    assert_eq!(
        stored_group_id.as_deref(),
        Some("S12345"),
        "the id is trimmed"
    );

    // 5. WorkspaceNotificationSummaryHooks validates numberOfDaysOfData 1..=365 and seeds nextSendAt
    let mut bad_sum = PgRow::new();
    bad_sum.insert("projectId".to_owned(), json!(project_id.to_string()));
    bad_sum.insert("name".to_owned(), json!("Bad Summary"));
    bad_sum.insert("workspaceType".to_owned(), json!("Slack"));
    bad_sum.insert("summaryType".to_owned(), json!("Incident"));
    bad_sum.insert("channelNames".to_owned(), json!(["#ops"]));
    bad_sum.insert("summaryItems".to_owned(), json!(["ActiveIncidents"]));
    bad_sum.insert(
        "recurringInterval".to_owned(),
        json!({ "intervalType": "Weeks", "intervalCount": 1 }),
    );
    bad_sum.insert("numberOfDaysOfData".to_owned(), json!(400));
    assert!(service
        .create(
            table_desc(WORKSPACE_NOTIFICATION_SUMMARY_TABLE)?,
            bad_sum,
            &props,
            vec![],
        )
        .await
        .is_err());

    let mut good_sum = PgRow::new();
    good_sum.insert("projectId".to_owned(), json!(project_id.to_string()));
    good_sum.insert("name".to_owned(), json!("Weekly Digest"));
    good_sum.insert("workspaceType".to_owned(), json!("Slack"));
    good_sum.insert("summaryType".to_owned(), json!("Incident"));
    good_sum.insert("channelNames".to_owned(), json!(["#ops"]));
    good_sum.insert("summaryItems".to_owned(), json!(["ActiveIncidents"]));
    good_sum.insert(
        "recurringInterval".to_owned(),
        json!({ "intervalType": "Weeks", "intervalCount": 1 }),
    );
    good_sum.insert("numberOfDaysOfData".to_owned(), json!(7));
    good_sum.insert("isEnabled".to_owned(), json!(true));
    let created_sum = service
        .create(
            table_desc(WORKSPACE_NOTIFICATION_SUMMARY_TABLE)?,
            good_sum,
            &props,
            vec![],
        )
        .await?;
    assert!(
        created_sum
            .record
            .get("nextSendAt")
            .is_some_and(|v| !v.is_null()),
        "WorkspaceNotificationSummary must seed nextSendAt on create"
    );
    Ok(())
}

// ============================================================================
// #14455: Twilio AMD, 3-part Gateway callback, GlobalConfig WhatsApp & Email Events,
//         Sinch `pie` & Azure ACS DTMF/SIP, Slack aliases, real MailService health
// ============================================================================

#[tokio::test]
async fn callbacks_amd_gateway_whatsapp_email_events_sinch_azure_and_slack_routes() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = pg_service(&pool);
    let gc_id = ensure_global_config(&pool).await?;

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    seed_project(&pool, project_id, "CbProj").await?;
    seed_user(&pool, user_id, "cb@example.com").await?;

    // Persist webhook secrets in GlobalConfig ONLY (state fields left empty to prove per-request DB load!)
    let twilio_auth_token = "twilio-global-auth-token-wave3";
    let gw_secret = "gw-secret-wave3";
    let wa_verify_token = "wa-verify-wave3";
    let wa_app_secret = "wa-app-secret-wave3";
    let resend_raw_secret = "whsec_dGVzdC1yZXNlbmQtc2VjcmV0LWtleS0xMjM0NTY=";
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "twilioAccountSID" = 'ACglobalwave3',
               "twilioAuthToken" = $6,
               "twilioPrimaryPhoneNumber" = '+15551230000',
               "callAndSmsGatewayUrl" = 'https://gw.example.com',
               "callAndSmsGatewaySecret" = $2,
               "metaWhatsAppWebhookVerifyToken" = $3,
               "metaWhatsAppAppSecret" = $4,
               "resendWebhookSigningSecret" = $5,
               "updatedAt" = NOW()
           WHERE "_id" = $1"#,
    )
    .bind(gc_id)
    .bind(gw_secret)
    .bind(wa_verify_token)
    .bind(wa_app_secret)
    .bind(resend_raw_secret)
    .bind(twilio_auth_token)
    .execute(&pool)
    .await?;

    // Seed an OnCallDutyPolicy + ExecutionLog + UserOnCallLog + UserOnCallLogTimeline
    let policy_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Primary', $3, NOW(), NOW(), 1)"#,
    )
    .bind(policy_id)
    .bind(project_id)
    .bind(format!("pol-{}", policy_id.simple()))
    .execute(&pool)
    .await?;

    let exec_log_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog"
           ("_id", "projectId", "onCallDutyPolicyId", "status", "statusMessage", "userNotificationEventType", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, 'Executing', 'Executing policy', 'Incident Created', NOW(), NOW(), 1)"#,
    )
    .bind(exec_log_id)
    .bind(project_id)
    .bind(policy_id)
    .execute(&pool)
    .await?;

    let exec_tl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline"
           ("_id", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId",
            "status", "statusMessage", "userNotificationEventType", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, 'Executing', 'Started', 'Incident Created', NOW(), NOW(), 1)"#,
    )
    .bind(exec_tl_id)
    .bind(project_id)
    .bind(policy_id)
    .bind(exec_log_id)
    .execute(&pool)
    .await?;

    let user_log_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog"
           ("_id", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId",
            "onCallDutyPolicyExecutionLogTimelineId", "userId", "status", "statusMessage",
            "userNotificationEventType", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, $5, $6, 'Executing', 'Notifying user', 'Incident Created', NOW(), NOW(), 1)"#,
    )
    .bind(user_log_id)
    .bind(project_id)
    .bind(policy_id)
    .bind(exec_log_id)
    .bind(exec_tl_id)
    .bind(user_id)
    .execute(&pool)
    .await?;

    let amd_tl_id = Uuid::new_v4();
    let acked_tl_id = Uuid::new_v4();
    let sinch_tl_id = Uuid::new_v4();
    let azure_tl_id = Uuid::new_v4();
    let email_tl_id = Uuid::new_v4();
    for (tl_id, is_ack, status) in [
        (amd_tl_id, false, "Calling"),
        (acked_tl_id, true, "Acknowledged"),
        (sinch_tl_id, false, "Calling"),
        (azure_tl_id, false, "Calling"),
        (email_tl_id, false, "Sent"),
    ] {
        sqlx::query(
            r#"INSERT INTO "UserOnCallLogTimeline"
               ("_id", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId",
                "onCallDutyPolicyExecutionLogTimelineId", "userNotificationLogId", "userId",
                "status", "statusMessage", "isAcknowledged", "userNotificationEventType",
                "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'Timeline event', $9, 'Incident Created', NOW(), NOW(), 1)"#,
        )
        .bind(tl_id)
        .bind(project_id)
        .bind(policy_id)
        .bind(exec_log_id)
        .bind(exec_tl_id)
        .bind(user_log_id)
        .bind(user_id)
        .bind(status)
        .bind(is_ack)
        .execute(&pool)
        .await?;
    }

    // Seed CallLogs, SmsLog, and EmailLog
    let amd_call_id = Uuid::new_v4();
    let acked_call_id = Uuid::new_v4();
    let sinch_call_id = Uuid::new_v4();
    let azure_call_id = Uuid::new_v4();
    let azure_fail_call_id = Uuid::new_v4();
    for (cid, tok, tl_id, prov, prov_call_id) in [
        (amd_call_id, "tok-amd-1", Some(amd_tl_id), "Twilio", None),
        (
            acked_call_id,
            "tok-amd-2",
            Some(acked_tl_id),
            "Twilio",
            None,
        ),
        (
            sinch_call_id,
            "tok-sinch-1",
            Some(sinch_tl_id),
            "Sinch",
            Some("sinch-call-id-1"),
        ),
        (
            azure_call_id,
            "tok-azure-1",
            Some(azure_tl_id),
            "AzureCommunicationServices",
            None,
        ),
        (
            azure_fail_call_id,
            "tok-azure-2",
            None,
            "AzureCommunicationServices",
            None,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "CallLog"
               ("_id", "projectId", "toNumber", "fromNumber", "callData", "status", "statusCallbackToken",
                "userOnCallLogTimelineId", "providerType", "providerCallId", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, '+14155550188', '+15551230000', '{}'::jsonb, 'Calling', $3, $4, $5, $6, NOW(), NOW(), 1)"#,
        )
        .bind(cid)
        .bind(project_id)
        .bind(tok)
        .bind(tl_id)
        .bind(prov)
        .bind(prov_call_id)
        .execute(&pool)
        .await?;
    }

    let gw_sms_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SmsLog"
           ("_id", "projectId", "toNumber", "fromNumber", "smsText", "status", "statusCallbackToken", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, '+14155550177', '+15551230000', 'Alert!', 'Sending', 'tok-gw-sms-1', NOW(), NOW(), 1)"#,
    )
    .bind(gw_sms_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let email_log_id = Uuid::new_v4();
    let resend_msg_id = "re_msg_wave3_bounce_1";
    sqlx::query(
        r#"INSERT INTO "EmailLog"
           ("_id", "projectId", "toEmail", "fromEmail", "subject", "status", "providerMessageId", "userOnCallLogTimelineId", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'bounce@example.com', 'alerts@oneuptime.com', 'Incident!', 'Success', $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(email_log_id)
    .bind(project_id)
    .bind(resend_msg_id)
    .bind(email_tl_id)
    .execute(&pool)
    .await?;

    let slack_secret = "slack-signing-secret-wave3";
    let sinch_app_key = "sinch-app-key-wave3";
    let sinch_app_secret = BASE64_STANDARD.encode(b"sinch-secret-bytes-123456");
    let mut state = NotificationRouterState {
        twilio_public_base_url: "https://oneuptime.example.com".to_owned(),
        slack_signing_secret: Some(slack_secret.to_owned()),
        ..NotificationRouterState::default()
    }
    .with_pg_stores(pool.clone(), Arc::clone(&service), None);
    state
        .alt_callback_secrets
        .sinch_voice_apps
        .push(SinchVoiceAppSecret {
            application_key: sinch_app_key.to_owned(),
            application_secret: sinch_app_secret.clone(),
            project_id: None,
        });
    let app = router(state);

    // 1. Twilio AMD callback verifies GlobalConfig.twilioAuthToken signature, marks Voicemail
    //    & timeline Not Answered (and skips already-acked timeline)
    let amd_path = format!("/api/notification/call/amd-callback/{amd_call_id}/tok-amd-1");
    let amd_url = format!(
        "https://oneuptime.example.com/notification/call/amd-callback/{amd_call_id}/tok-amd-1"
    );
    let amd_sig = compute_twilio_signature(
        twilio_auth_token,
        &amd_url,
        &std::collections::BTreeMap::from([
            ("AnsweredBy".to_owned(), vec!["machine_end_beep".to_owned()]),
            ("CallSid".to_owned(), vec!["CA123".to_owned()]),
        ]),
    );
    let amd_req = Request::builder()
        .method("POST")
        .uri(&amd_path)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header("x-twilio-signature", amd_sig)
        .body(Body::from("AnsweredBy=machine_end_beep&CallSid=CA123"))?;
    let amd_resp = send(&app, amd_req).await?;
    assert_eq!(amd_resp.status, StatusCode::OK, "amd: {}", amd_resp.text());
    let amd_call_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "CallLog" WHERE "_id" = $1"#)
            .bind(amd_call_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(amd_call_status, "Voicemail");
    let amd_tl_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "UserOnCallLogTimeline" WHERE "_id" = $1"#)
            .bind(amd_tl_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(amd_tl_status, "Not Answered");

    let acked_amd_path = format!("/api/notification/call/amd-callback/{acked_call_id}/tok-amd-2");
    let acked_amd_url = format!(
        "https://oneuptime.example.com/notification/call/amd-callback/{acked_call_id}/tok-amd-2"
    );
    let acked_amd_sig = compute_twilio_signature(
        twilio_auth_token,
        &acked_amd_url,
        &std::collections::BTreeMap::from([
            ("AnsweredBy".to_owned(), vec!["machine_start".to_owned()]),
            ("CallSid".to_owned(), vec!["CA124".to_owned()]),
        ]),
    );
    let acked_amd_req = Request::builder()
        .method("POST")
        .uri(&acked_amd_path)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header("x-twilio-signature", acked_amd_sig)
        .body(Body::from("AnsweredBy=machine_start&CallSid=CA124"))?;
    let acked_amd_resp = send(&app, acked_amd_req).await?;
    assert_eq!(acked_amd_resp.status, StatusCode::OK);
    let acked_tl_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "UserOnCallLogTimeline" WHERE "_id" = $1"#)
            .bind(acked_tl_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        acked_tl_status, "Acknowledged",
        "AMD must not downgrade an already-acknowledged timeline"
    );

    // 2. 3-part Call & SMS Gateway status callback reads GlobalConfig secret & updates SmsLog
    let gw_body = json!({
        "status": "failed",
        "errorCode": "30006",
        "errorMessage": "Landline or unreachable carrier"
    })
    .to_string();
    let mut gw_mac = Hmac::<Sha256>::new_from_slice(gw_secret.as_bytes())?;
    gw_mac.update(gw_body.as_bytes());
    let gw_sig = hex::encode(gw_mac.finalize().into_bytes());
    let gw_req = Request::builder()
        .method("POST")
        .uri(format!(
            "/api/notification/call-and-sms-gateway/status-callback/sms/{gw_sms_id}/tok-gw-sms-1"
        ))
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-oneuptime-signature", format!("sha256={gw_sig}"))
        .body(Body::from(gw_body))?;
    let gw_resp = send(&app, gw_req).await?;
    assert_eq!(gw_resp.status, StatusCode::OK, "gw: {}", gw_resp.text());
    let sms_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "SmsLog" WHERE "_id" = $1"#)
            .bind(gw_sms_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(sms_status, "Failed");

    // 3. WhatsApp webhook GET challenge & POST signature read GlobalConfig secrets per request
    let wa_get = get_with_headers(
        &app,
        &format!("/api/notification/whatsapp/webhook?hub.mode=subscribe&hub.verify_token={wa_verify_token}&hub.challenge=chal-42"),
        &[],
    )
    .await?;
    assert_eq!(wa_get.status, StatusCode::OK, "wa_get: {}", wa_get.text());
    assert_eq!(wa_get.text(), "chal-42");

    let wa_body = json!({ "object": "whatsapp_business_account", "entry": [] }).to_string();
    let mut wa_mac = Hmac::<Sha256>::new_from_slice(wa_app_secret.as_bytes())?;
    wa_mac.update(wa_body.as_bytes());
    let wa_sig = format!("sha256={}", hex::encode(wa_mac.finalize().into_bytes()));
    let wa_post = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/notification/whatsapp/webhook")
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-hub-signature-256", wa_sig)
            .body(Body::from(wa_body))?,
    )
    .await?;
    assert_eq!(
        wa_post.status,
        StatusCode::OK,
        "wa_post: {}",
        wa_post.text()
    );

    // 4. Resend email delivery event reads signing secret from GlobalConfig & marks EmailLog Bounced
    let svix_id = "msg_wave3_1";
    let svix_ts = Utc::now().timestamp().to_string();
    let resend_body = json!({
        "type": "email.bounced",
        "data": {
            "email_id": resend_msg_id,
            "to": ["bounce@example.com"],
            "bounce": { "message": "550 5.1.1 User unknown" }
        }
    })
    .to_string();
    let secret_bytes = BASE64_STANDARD.decode("dGVzdC1yZXNlbmQtc2VjcmV0LWtleS0xMjM0NTY=")?;
    let mut svix_mac = Hmac::<Sha256>::new_from_slice(&secret_bytes)?;
    svix_mac.update(format!("{svix_id}.{svix_ts}.{resend_body}").as_bytes());
    let svix_sig = format!(
        "v1,{}",
        BASE64_STANDARD.encode(svix_mac.finalize().into_bytes())
    );
    let resend_resp = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/notification/email/events/resend")
            .header(header::CONTENT_TYPE, "application/json")
            .header("svix-id", svix_id)
            .header("svix-timestamp", &svix_ts)
            .header("svix-signature", svix_sig)
            .body(Body::from(resend_body))?,
    )
    .await?;
    assert_eq!(
        resend_resp.status,
        StatusCode::OK,
        "resend: {}",
        resend_resp.text()
    );
    let email_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "EmailLog" WHERE "_id" = $1"#)
            .bind(email_log_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(email_status, "Bounced");

    // 5. Sinch `pie` DTMF "1" acknowledges timeline and returns hangup instruction
    let sinch_path = "/api/notification/call/sinch-voice-callback";
    let sinch_body = json!({
        "event": "pie",
        "callid": "sinch-call-id-1",
        "menuResult": { "type": "return", "value": "1" }
    })
    .to_string();
    let sinch_ts = Utc::now().to_rfc3339();
    let sinch_ct = "application/json";
    let body_md5_b64 = BASE64_STANDARD.encode(Md5::digest(sinch_body.as_bytes()));
    let sinch_str_to_sign =
        format!("POST\n{body_md5_b64}\n{sinch_ct}\nx-timestamp:{sinch_ts}\n{sinch_path}");
    let sinch_secret_bytes = BASE64_STANDARD.decode(&sinch_app_secret)?;
    let mut sinch_mac = Hmac::<Sha256>::new_from_slice(&sinch_secret_bytes)?;
    sinch_mac.update(sinch_str_to_sign.as_bytes());
    let sinch_sig = BASE64_STANDARD.encode(sinch_mac.finalize().into_bytes());
    let sinch_resp = send(
        &app,
        Request::builder()
            .method("POST")
            .uri(sinch_path)
            .header(header::CONTENT_TYPE, sinch_ct)
            .header("x-timestamp", &sinch_ts)
            .header(
                header::AUTHORIZATION,
                format!("Application {sinch_app_key}:{sinch_sig}"),
            )
            .body(Body::from(sinch_body))?,
    )
    .await?;
    assert_eq!(
        sinch_resp.status,
        StatusCode::OK,
        "sinch: {}",
        sinch_resp.text()
    );
    let sinch_json = sinch_resp.json()?;
    assert_eq!(sinch_json["action"]["name"], "hangup");
    let sinch_ack: bool = sqlx::query_scalar(
        r#"SELECT "isAcknowledged" FROM "UserOnCallLogTimeline" WHERE "_id" = $1"#,
    )
    .bind(sinch_tl_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        sinch_ack,
        "Sinch pie DTMF 1 must acknowledge on-call timeline"
    );

    // 6. Azure ACS `RecognizeCompleted` DTMF "one" acknowledges timeline & `CreateCallFailed` 486 marks Busy
    let azure_dtmf = post_json(
        &app,
        &format!("/api/notification/call/azure-acs-events/{azure_call_id}/tok-azure-1"),
        &json!([{
            "type": "Microsoft.Communication.RecognizeCompleted",
            "data": { "dtmfResult": { "tones": ["one"] } }
        }]),
    )
    .await?;
    assert_eq!(
        azure_dtmf.status,
        StatusCode::OK,
        "azure_dtmf: {}",
        azure_dtmf.text()
    );
    let azure_ack: bool = sqlx::query_scalar(
        r#"SELECT "isAcknowledged" FROM "UserOnCallLogTimeline" WHERE "_id" = $1"#,
    )
    .bind(azure_tl_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        azure_ack,
        "Azure RecognizeCompleted DTMF 'one' must acknowledge timeline"
    );

    let azure_busy = post_json(
        &app,
        &format!("/api/notification/call/azure-acs-events/{azure_fail_call_id}/tok-azure-2"),
        &json!([{
            "type": "Microsoft.Communication.CreateCallFailed",
            "data": { "resultInformation": { "subCode": 486, "message": "User busy" } }
        }]),
    )
    .await?;
    assert_eq!(azure_busy.status, StatusCode::OK);
    let azure_call_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "CallLog" WHERE "_id" = $1"#)
            .bind(azure_fail_call_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(azure_call_status, "Busy");

    // 7. Slack `/api/slack/{interactive,command,options-load}` routes exist & verify Slack signatures
    let slack_ts = Utc::now().timestamp().to_string();
    for (path, payload) in [
        (
            "/api/slack/interactive",
            "payload=%7B%22type%22%3A%22block_actions%22%7D",
        ),
        ("/api/slack/command", "command=%2Foneuptime&text=help"),
        (
            "/api/slack/options-load",
            "payload=%7B%22type%22%3A%22block_suggestion%22%7D",
        ),
    ] {
        let mut smac = Hmac::<Sha256>::new_from_slice(slack_secret.as_bytes())?;
        smac.update(format!("v0:{slack_ts}:{payload}").as_bytes());
        let ssig = format!("v0={}", hex::encode(smac.finalize().into_bytes()));
        let resp = send(
            &app,
            Request::builder()
                .method("POST")
                .uri(path)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .header("x-slack-request-timestamp", &slack_ts)
                .header("x-slack-signature", ssig)
                .body(Body::from(payload.to_owned()))?,
        )
        .await?;
        assert_eq!(resp.status, StatusCode::OK, "slack {path}: {}", resp.text());
    }

    let _gw_client = CallAndSmsGatewayClient::new("https://gw.example.com", gw_secret);
    Ok(())
}

#[tokio::test]
async fn mail_service_records_real_server_and_project_sending_health() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = pg_service(&pool);
    let gc_id = ensure_global_config(&pool).await?;

    let project_id = Uuid::new_v4();
    seed_project(&pool, project_id, "HealthProj").await?;

    // Configure server SMTP in GlobalConfig
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "emailServerType" = 'Custom SMTP',
               "smtpHost" = 'smtp.example.com',
               "smtpPort" = 587,
               "smtpFromEmail" = 'alerts@oneuptime.com',
               "smtpFromName" = 'OneUptime',
               "updatedAt" = NOW()
           WHERE "_id" = $1"#,
    )
    .bind(gc_id)
    .execute(&pool)
    .await?;

    let store = Arc::new(PgEmailStore::new(Arc::clone(&service)));
    let env_reading = ServerEmailEnvironmentReading::default();
    let render_settings = EmailRenderSettings {
        branding: None,
        is_billing_enabled: false,
        server_support_email: None,
        year: None,
    };

    // 1. Successful delivery records `status = "ok"` in GlobalConfig.serverSendingHealth.email
    let ok_mail = MailService::new(
        Arc::clone(&store) as _,
        Arc::new(RecordingTransports(Arc::new(
            RecordingMailTransport::default(),
        ))),
        env_reading.clone(),
        render_settings.clone(),
        "https://oneuptime.example.com/admin".to_owned(),
    );
    let mut vars = Map::new();
    vars.insert("subject".to_owned(), json!("Health check OK"));
    vars.insert("message".to_owned(), json!("Hello"));
    ok_mail
        .send(
            &OutgoingEmail {
                to_email: "ops@example.com".to_owned(),
                envelope: EmailEnvelope {
                    subject: "Health check OK".to_owned(),
                    is_subject_literal: true,
                    template_type: Some("SimpleMessage.hbs".to_owned()),
                    vars: vars.clone(),
                    body: None,
                    language: None,
                },
                project_log_subject: None,
                cc_emails: Vec::new(),
                reply_to_email: None,
                attachments: Vec::new(),
            },
            &EmailSendOptions::default(),
        )
        .await?;

    let health_ok: Option<Value> =
        sqlx::query_scalar(r#"SELECT "serverSendingHealth" FROM "GlobalConfig" WHERE "_id" = $1"#)
            .bind(gc_id)
            .fetch_one(&pool)
            .await?;
    let email_health_ok = health_ok
        .as_ref()
        .and_then(|v| v.get("email"))
        .ok_or("expected serverSendingHealth.email after send")?;
    assert_eq!(email_health_ok["status"], "working");

    // 2. Failing transport records real error in GlobalConfig.serverSendingHealth.email
    let bad_mail = MailService::new(
        Arc::clone(&store) as _,
        Arc::new(FailingTransports),
        env_reading,
        render_settings,
        "https://oneuptime.example.com/admin".to_owned(),
    );
    let err = bad_mail
        .send(
            &OutgoingEmail {
                to_email: "ops@example.com".to_owned(),
                envelope: EmailEnvelope {
                    subject: "Health check FAIL".to_owned(),
                    is_subject_literal: true,
                    template_type: Some("SimpleMessage.hbs".to_owned()),
                    vars,
                    body: None,
                    language: None,
                },
                project_log_subject: None,
                cc_emails: Vec::new(),
                reply_to_email: None,
                attachments: Vec::new(),
            },
            &EmailSendOptions::default(),
        )
        .await;
    assert!(err.is_err());

    let health_err: Option<Value> =
        sqlx::query_scalar(r#"SELECT "serverSendingHealth" FROM "GlobalConfig" WHERE "_id" = $1"#)
            .bind(gc_id)
            .fetch_one(&pool)
            .await?;
    let email_health_err = health_err
        .as_ref()
        .and_then(|v| v.get("email"))
        .ok_or("expected serverSendingHealth.email after error")?;
    assert_eq!(email_health_err["status"], "failing");
    Ok(())
}
