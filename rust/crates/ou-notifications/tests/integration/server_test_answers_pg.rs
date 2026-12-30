//! What the "Send test" buttons of the Admin Dashboard are answered: each of the four routes, in
//! each way its test can end, through what a server saved as its settings. The answers are kept
//! in `tests/fixtures/server_test_send_answers.json`, which the Dashboard's own code reads
//! (`RustServerTestSendAnswers.test.tsx`): of one it does not know, it says that the server did
//! not say how the test went. `UPDATE_SERVER_TEST_ANSWERS_FIXTURE=1` writes them anew.

use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use axum::Router;
use ou_config::EnvSource;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::email_service::MailService;
use ou_notifications::email_settings::ServerEmailEnvironmentReading;
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::messaging_push::ExpoPushClient;
use ou_notifications::router::stores::PgNotificationDataStore;
use ou_notifications::router::NotificationRouterState;
use ou_notifications::saved_telephony::save_server_telephony;
use ou_notifications::server_test_sends::SmsDeliveryWait;
use ou_notifications::UnifiedPushDeviceKeys;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::router_support::{
    post_json_with_headers, router, Captured, FakeProvider, PostOffice, TestAuthFixture, TestResult,
};
use crate::telephony_support::{loopback_dispatcher, PUBLIC_URL};

const ADA: &str = "ada@example.com";

// Twilio answers by the number.
const ON_ITS_WAY: &str = "+14155550100";
const DELIVERED: &str = "+14155550101";
const NOT_DELIVERED: &str = "+14155550102";
const REFUSED: &str = "+14155550103";

fn is_about(asked: &Captured, number: &str) -> bool {
    asked.path.contains(number.trim_start_matches('+'))
        || asked.form_value("To").as_deref() == Some(number)
}

/// Twilio, handed an SMS or a call, or asked how an SMS stands.
fn twilio(asked: &Captured) -> (StatusCode, String) {
    let is_handed_one = asked.method == "POST";
    let (status, answer) = if is_handed_one && is_about(asked, REFUSED) {
        let why = "The 'To' number +14155550103 is not a valid phone number.";
        let refusal = json!({ "code": 21211, "message": why, "status": 400 });
        (StatusCode::BAD_REQUEST, refusal)
    } else if is_handed_one {
        let to = asked.form_value("To").unwrap_or_default();
        let sid = format!("SM{}", to.trim_start_matches('+'));
        (
            StatusCode::CREATED,
            json!({ "sid": sid, "status": "queued" }),
        )
    } else if is_about(asked, DELIVERED) {
        (StatusCode::OK, json!({ "status": "delivered" }))
    } else if is_about(asked, NOT_DELIVERED) {
        let standing = json!({ "status": "undelivered", "error_code": 30034 });
        (StatusCode::OK, standing)
    } else {
        (
            StatusCode::OK,
            json!({ "status": "sent", "error_code": null }),
        )
    };
    (status, answer.to_string())
}

/// Expo, which says of one phone that the app was removed from it.
fn expo(asked: &Captured) -> (StatusCode, String) {
    let is_gone = String::from_utf8_lossy(&asked.body).contains("[gone]");
    let ticket = if is_gone {
        json!({ "status": "error", "details": { "error": "DeviceNotRegistered" } })
    } else {
        json!({ "status": "ok", "id": "ticket-1" })
    };
    (StatusCode::OK, json!({ "data": [ticket] }).to_string())
}

/// The Admin Dashboard, and what its buttons were answered.
struct Buttons {
    app: Router,
    admin: TestAuthFixture,
    answers: Map<String, Value>,
}

impl Buttons {
    /// What the button of `channel` is answered.
    async fn answer(&self, channel: &str, to: &str) -> Result<Value, Box<dyn Error>> {
        let body = match channel {
            "email" => json!({ "toEmail": to }),
            "push" => json!({}),
            _ => json!({ "toPhone": to }),
        };
        let headers = self.admin.master_admin_headers();
        let headers: Vec<(&str, &str)> = headers
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .collect();
        let path = format!("/server-test/{channel}");
        let reply = post_json_with_headers(&self.app, &path, &headers, &body).await?;
        assert_eq!(reply.status, StatusCode::OK, "{path}: {}", reply.text());
        Ok(reply.json()?)
    }

    /// Presses the button of `channel`, for a test that ends like this.
    async fn press(&mut self, channel: &str, to: &str, ends: &str) -> TestResult {
        let answer = self.answer(channel, to).await?;
        self.answers.insert(format!("{channel}, {ends}"), answer);
        Ok(())
    }
}

#[tokio::test]
async fn each_test_send_answers_how_it_went_in_words_the_dashboard_knows() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let twilio = FakeProvider::answering(twilio).await?;
    let gateway = FakeProvider::start(StatusCode::OK, "{}").await?;
    let expo = FakeProvider::answering(expo).await?;
    let post_office = Arc::new(PostOffice::default());
    let mail_service = MailService::new(
        Arc::new(PgEmailStore::new(Arc::clone(&service))),
        Arc::clone(&post_office) as _,
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings::default(),
        PUBLIC_URL.to_owned(),
    );
    let admin = TestAuthFixture::build()?;
    let state = NotificationRouterState {
        mail_service: Some(Arc::new(mail_service)),
        twilio_api_base_url_override: Some(twilio.base_url.clone()),
        alternative_dispatcher: Arc::new(loopback_dispatcher()),
        expo_client: Some(Arc::new(ExpoPushClient::new(
            expo.base_url.clone(),
            expo.base_url.clone(),
            Some("expo-token".to_owned()),
        ))),
        sms_delivery_wait: SmsDeliveryWait {
            for_at_most: Duration::from_millis(500),
            ask_every: Duration::from_millis(50),
        },
        ..NotificationRouterState::default()
    }
    .with_auth_resolver(admin.resolver.clone())
    .with_pg_stores(pool.clone(), Arc::clone(&service), None);
    let mut buttons = Buttons {
        app: router(state),
        admin,
        answers: Map::new(),
    };

    // A server on which nothing is set up, and an admin without a phone or a browser.
    save_server_telephony(&pool, &json!({})).await?;
    let nothing = "not set up";
    buttons.press("email", ADA, nothing).await?;
    buttons.press("sms", ON_ITS_WAY, nothing).await?;
    buttons.press("call", ON_ITS_WAY, nothing).await?;
    buttons.press("push", "", nothing).await?;
    assert!(post_office.take().is_empty());
    assert!(twilio.requests().is_empty());

    sqlx::query(
        r#"UPDATE "GlobalConfig" SET "emailServerType" = 'Custom SMTP',
               "smtpHost" = 'smtp.example.com', "smtpPort" = 587, "smtpAuthType" = 'None',
               "smtpFromEmail" = 'oneuptime@example.com', "smtpFromName" = 'OneUptime'"#,
    )
    .execute(&pool)
    .await?;
    buttons.press("email", ADA, "accepted").await?;
    let sent = post_office.take();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].through.as_deref(), Some("smtp.example.com"));
    assert_eq!(sent[0].email.to, ADA);
    post_office.refuse(Some("535 5.7.8 Authentication failed"));
    buttons.press("email", ADA, "refused").await?;

    let account = json!({
        "twilioAccountSID": "AC1", "twilioAuthToken": "token-1",
        "twilioPrimaryPhoneNumber": "+15550001111",
    });
    save_server_telephony(&pool, &account).await?;
    buttons.press("sms", ON_ITS_WAY, "accepted").await?;
    buttons.press("sms", DELIVERED, "delivered").await?;
    buttons.press("sms", NOT_DELIVERED, "not delivered").await?;
    buttons.press("sms", REFUSED, "refused").await?;
    buttons.press("call", ON_ITS_WAY, "accepted").await?;
    buttons.press("call", REFUSED, "refused").await?;

    let through_gateway = json!({
        "callAndSmsProvider": "Gateway", "callAndSmsGatewayUrl": gateway.base_url,
        "callAndSmsGatewaySecret": "the secret of the gateway",
    });
    save_server_telephony(&pool, &through_gateway).await?;
    buttons
        .press("sms", ON_ITS_WAY, "accepted by a gateway")
        .await?;

    let project_id = Uuid::try_parse(&buttons.admin.project_id)?;
    let admin_id = Uuid::try_parse(&buttons.admin.master_admin_user_id)?;
    sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Acme', 'acme', 1)"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "slug", "version") VALUES ($1, $2, 'ada', 1)"#,
    )
    .bind(admin_id)
    .bind(ADA)
    .execute(&pool)
    .await?;
    // One of the phones is registered in the project twice, and one has no name.
    let register = |name: Option<&'static str>, token: &'static str| {
        sqlx::query(
            r#"INSERT INTO "UserPush" ("projectId", "userId", "deviceName", "deviceToken", "deviceType", "isVerified", "version")
               VALUES ($1, $2, $3, $4, 'android', TRUE, 1)"#,
        )
        .bind(project_id)
        .bind(admin_id)
        .bind(name)
        .bind(token)
        .execute(&pool)
    };
    register(Some("Pixel 9"), "ExponentPushToken[works]").await?;
    register(Some("Pixel 9"), "ExponentPushToken[works]").await?;
    register(None, "ExponentPushToken[works too]").await?;
    buttons.press("push", "", "accepted").await?;
    assert_eq!(expo.requests().len(), 2);
    register(Some("Old phone"), "ExponentPushToken[gone]").await?;
    buttons.press("push", "", "accepted by some").await?;
    sqlx::query(r#"DELETE FROM "UserPush""#)
        .execute(&pool)
        .await?;
    register(Some("Old phone"), "ExponentPushToken[gone]").await?;
    buttons.press("push", "", "refused").await?;
    register(Some("Pixel 9"), "ExponentPushToken[works]").await?;
    sqlx::query(r#"UPDATE "GlobalConfig" SET "disablePushNotifications" = TRUE"#)
        .execute(&pool)
        .await?;
    buttons.press("push", "", "turned off").await?;

    // A browser alone, on a server with one half of a pair of keys.
    sqlx::query(r#"UPDATE "GlobalConfig" SET "disablePushNotifications" = FALSE"#)
        .execute(&pool)
        .await?;
    sqlx::query(r#"UPDATE "UserPush" SET "deviceType" = 'web', "deviceToken" = '{}'"#)
        .execute(&pool)
        .await?;
    let env = EnvSource::from_pairs([("VAPID_PUBLIC_KEY", "half a pair")]);
    let state = NotificationRouterState {
        data_store: Some(Arc::new(
            PgNotificationDataStore::new(pool.clone(), Arc::clone(&service)).with_env(env),
        )),
        ..NotificationRouterState::default()
    };
    buttons.app = router(state.with_auth_resolver(buttons.admin.resolver.clone()));
    buttons.press("push", "", "no keys for a browser").await?;

    // The browser at an address that is none of its maker's, on a server whose webhooks may go to
    // private networks. No page goes there, so no test does (#22237).
    let push_service = FakeProvider::start(StatusCode::CREATED, "").await?;
    let keys = UnifiedPushDeviceKeys::generate()?;
    let subscription = json!({
        "endpoint": format!("{}/push/ada", push_service.base_url),
        "keys": { "p256dh": keys.p256dh, "auth": keys.auth },
    });
    sqlx::query(r#"UPDATE "UserPush" SET "deviceToken" = $1"#)
        .bind(subscription.to_string())
        .execute(&pool)
        .await?;
    let state = NotificationRouterState {
        webhook_ssrf_policy: SsrfPolicy {
            allow_private_networks: true,
            allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
            ..SsrfPolicy::default()
        },
        ..NotificationRouterState::default()
    }
    .with_auth_resolver(buttons.admin.resolver.clone())
    .with_pg_stores(pool.clone(), service, None);
    buttons.app = router(state);
    let answer = buttons.answer("push", "").await?;
    assert_eq!(answer["result"], "refused", "{answer}");
    let why = answer["message"].as_str().unwrap_or_default();
    assert!(
        why.contains("is not on an allowed browser push service host"),
        "{why}"
    );
    assert!(push_service.requests().is_empty());

    let answers = Value::Object(buttons.answers);
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/server_test_send_answers.json"
    );
    if std::env::var("UPDATE_SERVER_TEST_ANSWERS_FIXTURE").as_deref() == Ok("1") {
        std::fs::write(path, serde_json::to_string_pretty(&answers)? + "\n")?;
    }
    let kept: Value = serde_json::from_str(&std::fs::read_to_string(path)?)?;
    assert_eq!(answers, kept, "answered:\n{answers:#}");
    Ok(())
}
