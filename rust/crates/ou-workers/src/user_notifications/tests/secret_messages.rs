//! A message that holds a secret: every member of a project reads its logs, and none of them may
//! read the code that proves whose a phone number is (#16926).

use super::{local_ssrf_policy, mock_telephony_and_chat_router};
use crate::test_helpers::seed_row;
use crate::user_notifications::{ChannelDispatcher, NotificationAbout, GLOBAL_CONFIG_ID};
use axum::routing::post;
use axum::{Json, Router};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_notifications::messaging_push::{TelegramClient, WhatsAppClient};
use ou_notifications::voice_sms::{CallWords, TwimlStep};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::TcpListener;
use url::Url;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const CODE: &str = "482913";

pub(super) async fn serve(routes: Router) -> std::io::Result<SocketAddr> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, routes).await;
    });
    Ok(address)
}

fn dispatcher(pool: &PgPool, address: SocketAddr) -> ChannelDispatcher {
    ChannelDispatcher::new(
        pool.clone(),
        None,
        &EnvSource::new(),
        false,
        "https://oneuptime.example.com",
    )
    .with_twilio_base_url(format!("http://{address}"))
    .with_whatsapp_client(WhatsAppClient::new(format!("http://{address}")))
    .with_telegram_client(TelegramClient::new(format!("http://{address}")))
    .with_ssrf_policy(local_ssrf_policy())
}

pub(super) async fn project(pool: &PgPool, with: Value) -> Result<Uuid, Box<dyn std::error::Error>> {
    let mut row = json!({
        "name": "Acme",
        "enableSmsNotifications": true,
        "enableCallNotifications": true,
        "enableWhatsAppNotifications": true,
        "enableTelegramNotifications": true
    });
    if let (Some(row), Some(with)) = (row.as_object_mut(), with.as_object()) {
        row.extend(with.clone());
    }
    Ok(Uuid::parse_str(&seed_row(pool, "", "Project", row).await?)?)
}

/// Sends the code by SMS, call, WhatsApp and Telegram: which of them were sent.
async fn send_everywhere(dispatcher: &ChannelDispatcher, about: &NotificationAbout) -> [bool; 4] {
    let text = format!("Your code is {CODE}.");
    let steps = [TwimlStep::Say {
        message: text.clone(),
    }];
    let to = "+15551230001";
    [
        dispatcher.send_sms(to, &text, about).await.sent,
        dispatcher
            .make_call(to, &text, &steps, about)
            .await
            .sent,
        dispatcher
            .send_whatsapp(
                to,
                "code",
                "en",
                "Your code is {{1}}.",
                &["code".to_string()],
                &HashMap::from([("code".to_string(), CODE.to_string())]),
                &text,
                about,
            )
            .await
            .sent,
        dispatcher
            .send_telegram("12345", &text, None, about)
            .await
            .sent,
    ]
}

/// What the logs of the project hold of the texts, one line for each message.
async fn logged_texts(pool: &PgPool, project: Uuid) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT 'sms: ' || "smsText" FROM "SmsLog" WHERE "projectId" = $1
           UNION ALL
           SELECT 'call: ' || ("callData" ->> 'message') FROM "CallLog" WHERE "projectId" = $1
           UNION ALL
           SELECT 'whatsapp: ' || "messageText" FROM "WhatsAppLog" WHERE "projectId" = $1
           UNION ALL
           SELECT 'telegram: ' || "messageText" FROM "TelegramLog" WHERE "projectId" = $1
           ORDER BY 1"#,
    )
    .bind(project)
    .fetch_all(pool)
    .await
}

const NOT_LOGGED: [&str; 4] = [
    "call: This call is sensitive and is not logged",
    "sms: This message is sensitive and is not logged",
    "telegram: This message is sensitive and is not logged",
    "whatsapp: This message is sensitive and is not logged",
];

#[tokio::test]
async fn a_code_is_in_no_log_whether_it_is_sent_or_not() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let address = serve(mock_telephony_and_chat_router()).await?;
    let dispatcher = dispatcher(&pool, address);

    for (account, phone_id, bot_token, blocked, sent) in [
        ("AC_OK", "PHONE_OK", "ok", false, true),
        ("AC_FAIL", "PHONE_FAIL", "fail", false, false),
        ("AC_OK", "PHONE_OK", "ok", true, false),
    ] {
        sqlx::query(
            r#"UPDATE "GlobalConfig" SET
                   "metaWhatsAppAccessToken" = 'token', "metaWhatsAppPhoneNumberId" = $2,
                   "telegramBotToken" = $3, "telegramBotUsername" = 'acme_bot',
                   "twilioAccountSID" = $4, "twilioAuthToken" = 'token',
                   "twilioPrimaryPhoneNumber" = '+15550007777'
               WHERE "_id" = $1"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .bind(phone_id)
        .bind(bot_token)
        .bind(account)
        .execute(&pool)
        .await?;

        let of_a_code = project(&pool, json!({ "isBlocked": blocked })).await?;
        let about = NotificationAbout {
            project_id: Some(of_a_code),
            is_sensitive: true,
            ..NotificationAbout::default()
        };
        assert_eq!(send_everywhere(&dispatcher, &about).await, [sent; 4]);
        assert_eq!(logged_texts(&pool, of_a_code).await?, NOT_LOGGED);

        // A page is logged with its text, as before.
        let of_a_page = project(&pool, json!({ "isBlocked": blocked })).await?;
        let about = NotificationAbout {
            project_id: Some(of_a_page),
            ..NotificationAbout::default()
        };
        assert_eq!(send_everywhere(&dispatcher, &about).await, [sent; 4]);
        assert_eq!(
            logged_texts(&pool, of_a_page).await?,
            ["call", "sms", "telegram", "whatsapp"]
                .map(|log| format!("{log}: Your code is {CODE}.")),
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_gateway_is_told_that_a_code_is_a_secret() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let posted = Arc::new(Mutex::new(Vec::<Value>::new()));
    let taken = Arc::clone(&posted);
    let address = serve(Router::new().route(
        "/gateway",
        post(move |Json(body): Json<Value>| {
            let taken = Arc::clone(&taken);
            async move {
                taken.lock().push(body);
                Json(json!({ "ok": true }))
            }
        }),
    ))
    .await?;
    let dispatcher = dispatcher(&pool, address);
    let gateway = format!("http://{address}/gateway");
    sqlx::query(
        r#"UPDATE "GlobalConfig" SET
               "callAndSmsProvider" = 'Gateway', "callAndSmsGatewayUrl" = $2,
               "callAndSmsGatewaySecret" = 'gateway-secret'
           WHERE "_id" = $1"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .bind(&gateway)
    .execute(&pool)
    .await?;
    let project = project(&pool, json!({})).await?;
    let own_gateway = seed_row(
        &pool,
        &project.to_string(),
        "ProjectCallSMSConfig",
        json!({
            "name": "Our gateway",
            "providerType": "CallAndSmsGateway",
            "providerConfig": { "url": gateway },
            "providerSecrets": "{\"secret\":\"gateway-secret\"}",
            "usedFor": "Calls and SMS"
        }),
    )
    .await?;

    for own_settings in [None, Some(Uuid::parse_str(&own_gateway)?)] {
        for is_sensitive in [true, false] {
            let about = NotificationAbout {
                project_id: Some(project),
                project_call_sms_config_id: own_settings,
                is_sensitive,
                ..NotificationAbout::default()
            };
            let steps = [TwimlStep::Say {
                message: "Hello".to_string(),
            }];
            let sms = dispatcher.send_sms("+15551230001", "Hello", &about).await;
            assert!(sms.sent, "{}", sms.status_message);
            let call = dispatcher
                .make_call("+15551230001", "Hello", &steps, &about)
                .await;
            assert!(call.sent, "{}", call.status_message);
            let told: Vec<Value> = posted.lock().drain(..).collect();
            let events: Vec<_> = told
                .iter()
                .map(|body| (body["event"].as_str(), body["isSensitive"].as_bool()))
                .collect();
            assert_eq!(
                events,
                [
                    (Some("sms"), Some(is_sensitive)),
                    (Some("call"), Some(is_sensitive))
                ],
                "own settings: {own_settings:?}"
            );
            // Neither is a page, so there is nothing to acknowledge.
            for body in &told {
                assert_eq!(body["actions"], Value::Null, "{body}");
                assert_eq!(body["project"], json!({ "id": project, "name": "Acme" }));
            }
        }
    }
    Ok(())
}

/// Plivo asks for the words of a call once it is answered, and the log no longer has them.
#[tokio::test]
async fn the_words_of_a_call_that_is_not_logged_are_kept_for_its_provider() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let address = serve(mock_telephony_and_chat_router()).await?;
    let cache = Arc::new(LocalCacheBackend::new(64));
    let mut dispatcher =
        dispatcher(&pool, address).with_cache(Arc::clone(&cache) as Arc<dyn CacheBackend>);
    dispatcher.alternative_dispatcher = std::mem::take(&mut dispatcher.alternative_dispatcher)
        .asking_instead(Url::parse(&format!("http://{address}"))?);
    let project = project(&pool, json!({})).await?;
    let plivo = seed_row(
        &pool,
        &project.to_string(),
        "ProjectCallSMSConfig",
        json!({
            "name": "Plivo",
            "providerType": "Plivo",
            "providerConfig": {
                "authId": "PLIVO_OK",
                "fromNumber": "+15559990001"
            },
            "providerSecrets": "{\"authToken\":\"plivo-token\"}",
            "usedFor": "Calls and SMS"
        }),
    )
    .await?;
    let about = NotificationAbout {
        project_id: Some(project),
        project_call_sms_config_id: Some(Uuid::parse_str(&plivo)?),
        is_sensitive: true,
        ..NotificationAbout::default()
    };
    let words = format!("Ihr Code ist {CODE}.");
    let in_german = CallWords {
        language: "de",
        write: &|_, _| {
            let message = words.clone();
            (words.clone(), vec![TwimlStep::Say { message }])
        },
    };
    let call = dispatcher
        .make_call_in_their_language("+15551230001", &in_german, &about)
        .await;
    assert!(call.sent, "{}", call.status_message);

    let log: Uuid = sqlx::query_scalar(r#"SELECT "_id" FROM "CallLog" WHERE "projectId" = $1"#)
        .bind(project)
        .fetch_one(&pool)
        .await?;
    let kept = cache
        .get(&format!("secret-call-words:{log}"))
        .await?
        .ok_or("the words of the call were not kept")?;
    let kept: Value = serde_json::from_str(&kept)?;
    assert_eq!(kept["message"], json!(words));
    assert_eq!(kept["language"], json!("de"));
    Ok(())
}
