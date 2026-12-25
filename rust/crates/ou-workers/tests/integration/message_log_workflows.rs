//! The workflows that wait for the log of a message (#17122): a text, a call, a push notification,
//! a WhatsApp or a Telegram message, a webhook and a chat message start them once each, when the
//! log says what became of the message.

use axum::http::StatusCode;
use axum::Router;
use ou_config::EnvSource;
use ou_db_pg::testing::ToldWorkflows;
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::messaging_push::{
    ExpoPlatform, ExpoPushClient, ExpoPushTarget, PushDeliveryLevel, TelegramClient, WhatsAppClient,
};
use ou_notifications::slack::SlackClient;
use ou_notifications::voice_sms::TwimlStep;
use ou_workers::user_notifications::{ChannelDispatcher, NotificationAbout};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap};
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const TO: &str = "+14155550123";

/// Every provider at once on 127.0.0.1: what each of them answers to a message it takes.
async fn providers() -> std::io::Result<String> {
    let taken = json!({
        "sid": "SM1",
        "data": [{ "status": "ok", "id": "ticket-1" }],
        "messages": [{ "id": "wamid.1" }],
        "ok": true, "result": { "message_id": 77 },
        "ts": "1700000001.000200", "channel": "D0123",
    })
    .to_string();
    let app = Router::new().fallback(move || {
        let taken = taken.clone();
        async move { (StatusCode::CREATED, taken) }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(format!("http://{address}"))
}

/// A project that has every kind of message turned on and Slack connected.
async fn project(pool: &PgPool) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableSmsNotifications",
               "enableCallNotifications", "enableWhatsAppNotifications", "enableTelegramNotifications")
           VALUES ($1, 1, 'Acme', $2, TRUE, TRUE, TRUE, TRUE)"#,
    )
    .bind(id)
    .bind(id.to_string())
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken" ("_id", "version", "projectId", "workspaceType",
               "workspaceProjectId", "authToken", "miscData")
           VALUES ($1, 1, $2, 'Slack', 'T1', 'slack-token', '{}'::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "version", "metaWhatsAppAccessToken",
               "metaWhatsAppPhoneNumberId", "telegramBotToken")
           VALUES ('00000000-0000-0000-0000-000000000000', 1, 'meta-token', '10987', 'bot-token')
           ON CONFLICT ("_id") DO UPDATE
           SET "metaWhatsAppAccessToken" = EXCLUDED."metaWhatsAppAccessToken",
               "metaWhatsAppPhoneNumberId" = EXCLUDED."metaWhatsAppPhoneNumberId",
               "telegramBotToken" = EXCLUDED."telegramBotToken""#,
    )
    .execute(pool)
    .await?;
    Ok(id)
}

/// Sends one message of each kind to a person of `project`, and says which kinds went out.
async fn send_each_kind(dispatcher: &ChannelDispatcher, project: Uuid, hook: &str) -> Vec<bool> {
    let about = NotificationAbout {
        project_id: Some(project),
        ..NotificationAbout::default()
    };
    let words = "Checkout API is down";
    let steps = [TwimlStep::Say {
        message: words.to_owned(),
    }];
    let push = ExpoPushTarget {
        to: "ExponentPushToken[device-1]".to_owned(),
        title: "Incident".to_owned(),
        body: words.to_owned(),
        url: None,
        level: PushDeliveryLevel::Standard,
        sound_name: None,
        volume: None,
        platform: ExpoPlatform::default(),
        category_id: None,
        data: BTreeMap::new(),
    };
    [
        dispatcher.send_sms(TO, words, &about).await,
        dispatcher
            .make_call(TO, words, &steps, "en-US", None, &about)
            .await,
        dispatcher
            .send_push(push, Some("ios"), Some("Phone"), &about)
            .await,
        dispatcher
            .send_whatsapp(
                TO,
                "oneuptime_alert",
                "en_US",
                words,
                &[],
                &HashMap::new(),
                words,
                &about,
            )
            .await,
        dispatcher.send_telegram("1001", words, None, &about).await,
        dispatcher
            .send_webhook(hook, None, None, &json!({ "text": words }), &about)
            .await,
        dispatcher
            .send_workspace_dm("Slack", "U1", "Incident", words, &about)
            .await,
    ]
    .map(|outcome| outcome.sent)
    .to_vec()
}

#[tokio::test]
async fn each_message_starts_the_workflows_of_its_log_once_it_says_how_it_ended() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(&pool).await?;
    let told = ToldWorkflows::install(&pool);
    let url = providers().await?;
    let env = EnvSource::from_pairs([
        ("GLOBAL_TWILIO_ACCOUNT_SID", "ACserver"),
        ("GLOBAL_TWILIO_AUTH_TOKEN", "server-token"),
        ("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER", "+15550001111"),
    ]);
    let dispatcher = ChannelDispatcher::new(pool.clone(), None, &env, false, "http://localhost")
        .with_twilio_base_url(url.as_str())
        .with_expo_push_client(ExpoPushClient::new(url.as_str(), url.as_str(), None))
        .with_whatsapp_client(WhatsAppClient::new(url.as_str()))
        .with_telegram_client(TelegramClient::new(url.as_str()))
        .with_slack_client(SlackClient::new(url.as_str(), false))
        .with_ssrf_policy(SsrfPolicy {
            allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
            ..SsrfPolicy::default()
        });
    let hook = format!("{url}/hook");

    assert_eq!(
        send_each_kind(&dispatcher, project, &hook).await,
        [true; 7],
        "every provider takes its message"
    );
    // Turned off, or taken back: none goes out by text, call, WhatsApp, Telegram or Slack.
    sqlx::query(
        r#"UPDATE "Project" SET "enableSmsNotifications" = FALSE, "enableCallNotifications" = FALSE,
               "enableWhatsAppNotifications" = FALSE, "enableTelegramNotifications" = FALSE"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(r#"DELETE FROM "WorkspaceProjectAuthToken""#)
        .execute(&pool)
        .await?;
    assert_eq!(
        send_each_kind(&dispatcher, project, &hook).await,
        [false, false, true, false, false, true, false]
    );

    for log in [
        "SmsLog",
        "CallLog",
        "PushNotificationLog",
        "WhatsAppLog",
        "TelegramLog",
        "WebhookLog",
        "WorkspaceNotificationLog",
    ] {
        let sql = format!(
            r#"SELECT jsonb_build_array("_id", "status", "statusMessage") FROM "{log}"
               ORDER BY "createdAt", "_id""#
        );
        let logged: Vec<Value> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_all(&pool)
            .await?;
        assert_eq!(logged.len(), 2, "{log}: {logged:?}");
        let handed: Vec<Value> = (told.rows_created(log).iter())
            .map(|row| json!([row["_id"], row["status"], row["statusMessage"]]))
            .collect();
        assert_eq!(handed, logged, "{log}");
    }
    Ok(())
}
