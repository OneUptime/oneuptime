//! A page that a provider does not take for one person, in what the server keeps of its channels
//! (#17138): a phone without WhatsApp, or somebody who blocked the bot, is kept with their name,
//! and the channel does not fail for it. A page that goes out to them takes them off the list.

use axum::http::Uri;
use ou_notifications::saved_telephony::save_server_telephony;

use super::secret_messages::{dispatcher, project, send_everywhere, serve};
use super::*;

const PHONE: &str = "+15551230001";
const CHAT: &str = "12345";

/// What is known of the server's channels.
async fn known(pool: &PgPool) -> Result<Value, sqlx::Error> {
    let known: Option<Value> =
        sqlx::query_scalar(r#"SELECT "serverSendingHealth" FROM "GlobalConfig""#)
            .fetch_one(pool)
            .await?;
    Ok(known.unwrap_or_default())
}

#[tokio::test]
async fn a_page_that_one_person_cannot_get_makes_no_channel_fail(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let settings = json!({
        "twilioAccountSID": "AC1", "twilioAuthToken": "token",
        "twilioPrimaryPhoneNumber": "+15550007777",
    });
    save_server_telephony(&pool, &settings).await?;
    sqlx::query(
        r#"UPDATE "GlobalConfig" SET "metaWhatsAppAccessToken" = 'token',
               "metaWhatsAppPhoneNumberId" = 'PHONE_OK', "telegramBotToken" = 'ok'"#,
    )
    .execute(&pool)
    .await?;
    let about = NotificationAbout {
        project_id: Some(project(&pool, json!({})).await?),
        ..NotificationAbout::default()
    };

    // Twilio, Meta and Telegram, which send this one person nothing.
    let refusing = Router::new().fallback(|asked: Uri| async move {
        let (status, answer) = if asked.path().starts_with("/2010-04-01/") {
            let why = "Attempt to send to unsubscribed recipient";
            (400, json!({ "code": 21610, "message": why }))
        } else if asked.path().starts_with("/bot") {
            let why = "Forbidden: bot was blocked by the user";
            (
                403,
                json!({ "ok": false, "error_code": 403, "description": why }),
            )
        } else {
            let why = "Message undeliverable";
            (400, json!({ "error": { "code": 131_026, "message": why } }))
        };
        let status = StatusCode::from_u16(status).unwrap_or(StatusCode::IM_A_TEAPOT);
        (status, Json(answer))
    });
    let refusing = dispatcher(&pool, serve(refusing).await?);
    assert_eq!(send_everywhere(&refusing, &about).await, [false; 4]);
    let refused = known(&pool).await?;
    for (channel, recipient, why) in [
        ("sms", PHONE, "Twilio error 21610: "),
        ("call", PHONE, "Twilio error 21610: "),
        ("whatsapp", PHONE, "Meta error 131026: "),
        ("telegram", CHAT, "Forbidden: bot was blocked by the user"),
    ] {
        let known = &refused[channel];
        let refusals = known["recipientRefusals"].as_array();
        assert_eq!(refusals.map(Vec::len), Some(1), "{channel}: {known}");
        let refusal = &known["recipientRefusals"][0];
        assert_eq!(refusal["recipient"], recipient, "{channel}");
        let said = refusal["reason"].as_str().unwrap_or_default();
        assert!(said.starts_with(why), "{channel}: {said}");
        for of_a_failure in ["status", "failingSince", "lastFailure"] {
            assert_eq!(known[of_a_failure], Value::Null, "{channel}: {known}");
        }
    }

    let taking = dispatcher(&pool, serve(mock_telephony_and_chat_router()).await?);
    assert_eq!(send_everywhere(&taking, &about).await, [true; 4]);
    let known = known(&pool).await?;
    for channel in ["sms", "call", "whatsapp", "telegram"] {
        let known = &known[channel];
        assert_eq!(known["status"], "working", "{channel}: {known}");
        assert_eq!(known["recipientRefusals"], Value::Null, "{channel}");
    }
    Ok(())
}
