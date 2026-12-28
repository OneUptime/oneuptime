//! Messages through Telegram's Bot API, Meta's WhatsApp Cloud API and Discord
//! webhooks, against local fakes: what is sent (Node `TelegramService.ts`,
//! `WhatsAppService.ts`), how the answers are read, and which messages are sent again.
use crate::support::{hang_up_server, refused_url, Answer, FakeServer, TestResult};
use ou_http_kit::sign_oneuptime_webhook;
use ou_markdown::{utf16_len, MAX_DISCORD_MESSAGE_LENGTH, TRUNCATED_TEXT_NOTE};
use ou_notifications::messaging_push::whatsapp_failure_reason;
use ou_notifications::tries::{Failure, Tries};
use ou_notifications::{
    is_valid_discord_webhook_url, is_valid_telegram_secret_token, scrub_telegram_bot_token,
    send_discord_webhook, verify_whatsapp_signature, MessagingError, TelegramClient,
    WhatsAppClient,
};
use serde_json::json;
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::time::Duration;

const BOT_TOKEN: &str = "123456:AAH-secret-bot-token";

fn provider_error(error: &MessagingError) -> Option<(&str, u16, &str)> {
    match error {
        MessagingError::Provider {
            provider,
            status_code,
            message,
            ..
        } => Some((provider.as_str(), *status_code, message.as_str())),
        _ => None,
    }
}

/// How soon a test sends a message again, and how soon one does that waits for a server to start.
const AT_ONCE: Duration = Duration::from_millis(1);
const A_MOMENT_LATER: Duration = Duration::from_millis(400);

// ---------------------------------------------------------------- Telegram

async fn telegram_answering(answer: Answer) -> std::io::Result<(FakeServer, TelegramClient)> {
    let server = FakeServer::start(vec![answer]).await?;
    let mut client = TelegramClient::new(format!("{}/", server.base));
    client.tries.first_wait = AT_ONCE;
    Ok((server, client))
}

#[tokio::test]
async fn telegram_message_is_sent_to_the_bots_send_message() -> TestResult {
    let (server, client) = telegram_answering(Answer::json(
        200,
        &json!({ "ok": true, "result": { "message_id": 77 } }),
    ))
    .await?;
    let id = client
        .send_message(
            &format!(" {BOT_TOKEN} "),
            "-100123",
            "<b>Down</b>",
            Some("HTML"),
        )
        .await?;
    assert_eq!(id, 77);
    let request = server.request(0)?;
    assert_eq!(request.path, format!("/bot{BOT_TOKEN}/sendMessage"));
    assert_eq!(
        request.json()?,
        json!({ "chat_id": "-100123", "text": "<b>Down</b>", "parse_mode": "HTML" })
    );
    Ok(())
}

#[tokio::test]
async fn telegram_plain_message_names_no_parse_mode() -> TestResult {
    let (server, client) = telegram_answering(Answer::json(200, &json!({ "ok": true }))).await?;
    assert_eq!(client.send_message(BOT_TOKEN, "42", "hi", None).await?, 0);
    assert_eq!(
        server.request(0)?.json()?,
        json!({ "chat_id": "42", "text": "hi" })
    );
    Ok(())
}

#[tokio::test]
async fn telegram_took_the_message_unless_it_says_ok_false() -> TestResult {
    // Node reads any other 2xx answer as sent: the message must not go out twice.
    let (_server, client) = telegram_answering(Answer::new(200, "not json")).await?;
    assert_eq!(client.send_message(BOT_TOKEN, "42", "hi", None).await?, 0);
    Ok(())
}

#[tokio::test]
async fn telegram_ok_false_is_its_refusal_in_its_words() -> TestResult {
    let (_server, client) = telegram_answering(Answer::json(
        200,
        &json!({ "ok": false, "description": "Bad Request: chat not found" }),
    ))
    .await?;
    let error = client
        .send_message(BOT_TOKEN, "42", "hi", None)
        .await
        .err()
        .ok_or("refused")?;
    assert_eq!(
        provider_error(&error),
        Some(("Telegram", 200, "Bad Request: chat not found"))
    );
    Ok(())
}

#[tokio::test]
async fn telegram_ok_false_without_words_is_nodes_api_error() -> TestResult {
    let (_server, client) = telegram_answering(Answer::json(200, &json!({ "ok": false }))).await?;
    let error = client
        .send_message(BOT_TOKEN, "42", "hi", None)
        .await
        .err()
        .ok_or("refused")?;
    assert_eq!(
        provider_error(&error),
        Some(("Telegram", 200, "Telegram API Error."))
    );
    Ok(())
}

#[tokio::test]
async fn telegram_error_status_is_its_refusal_or_nodes_failure_words() -> TestResult {
    let (_server, client) = telegram_answering(Answer::json(
        403,
        &json!({ "ok": false, "description": "Forbidden: bot was blocked by the user" }),
    ))
    .await?;
    let error = client
        .send_message(BOT_TOKEN, "42", "hi", None)
        .await
        .err()
        .ok_or("refused")?;
    assert_eq!(
        provider_error(&error),
        Some(("Telegram", 403, "Forbidden: bot was blocked by the user"))
    );

    let (_server, client) = telegram_answering(Answer::new(502, "<html>")).await?;
    let error = client
        .send_message(BOT_TOKEN, "42", "hi", None)
        .await
        .err()
        .ok_or("refused")?;
    assert_eq!(
        provider_error(&error),
        Some(("Telegram", 502, "Failed to send Telegram message."))
    );
    Ok(())
}

#[tokio::test]
async fn telegram_words_never_carry_the_bot_token() -> TestResult {
    let (_server, client) = telegram_answering(Answer::json(
        401,
        &json!({ "ok": false, "description": format!("token {BOT_TOKEN} is not valid") }),
    ))
    .await?;
    let error = client
        .send_message(BOT_TOKEN, "42", "hi", None)
        .await
        .err()
        .ok_or("refused")?;
    assert_eq!(
        provider_error(&error),
        Some(("Telegram", 401, "token [REDACTED] is not valid"))
    );
    Ok(())
}

#[tokio::test]
async fn telegram_message_that_never_reached_it_is_sent_again() -> TestResult {
    let refused = refused_url().await?;
    let mut client = TelegramClient::new(refused.to_string());
    client.tries.first_wait = A_MOMENT_LATER;
    let late_telegram = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        refused.start_server(vec![Answer::json(
            200,
            &json!({ "ok": true, "result": { "message_id": 5 } }),
        )])
    });
    assert_eq!(client.send_message(BOT_TOKEN, "42", "hi", None).await?, 5);
    assert_eq!(late_telegram.await??.hits(), 1);
    Ok(())
}

#[tokio::test]
async fn unreachable_telegram_error_never_carries_the_bot_token() -> TestResult {
    let refused = refused_url().await?;
    let mut client = TelegramClient::new(refused.to_string());
    client.tries.first_wait = AT_ONCE;
    let error = client
        .send_message(BOT_TOKEN, "42", "hi", None)
        .await
        .err()
        .ok_or("unreachable")?;
    assert!(matches!(&error, MessagingError::NotReached(m) if !m.contains("AAH-secret")));
    // It says why, and not at which address: that has the token in it.
    let words = error.to_string();
    let why = "Telegram could not be reached: the connection was refused";
    assert!(words.starts_with(why), "{words}");
    Ok(())
}

#[tokio::test]
async fn telegram_message_it_may_have_taken_is_not_sent_again() -> TestResult {
    let (base, connections) = hang_up_server().await?;
    let mut client = TelegramClient::new(base);
    client.tries.first_wait = AT_ONCE;
    assert!(client
        .send_message(BOT_TOKEN, "42", "hi", None)
        .await
        .is_err());
    assert_eq!(connections.load(Ordering::SeqCst), 1);
    Ok(())
}

#[test]
fn telegram_is_api_telegram_org_and_asked_again_for_half_a_minute() {
    let client = TelegramClient::default();
    assert_eq!(client.base_url, "https://api.telegram.org");
    let tries = Tries {
        most: 3,
        first_wait: Duration::from_secs(1),
        grows: 2,
        longest_wait: Duration::from_secs(15),
        begins_within: Duration::from_secs(30),
        again_after: Failure::Failed,
    };
    assert_eq!(client.tries, tries);
    assert_eq!(WhatsAppClient::default().tries, tries);
}

#[test]
fn telegram_secret_token_is_32_to_100_url_safe_characters() {
    assert!(is_valid_telegram_secret_token(&"a".repeat(32)));
    assert!(is_valid_telegram_secret_token(&format!(
        "{}-_Z9",
        "a".repeat(96)
    )));
    assert!(!is_valid_telegram_secret_token(&"a".repeat(31)));
    assert!(!is_valid_telegram_secret_token(&"a".repeat(101)));
    assert!(!is_valid_telegram_secret_token(&format!(
        "{}!",
        "a".repeat(40)
    )));
}

#[test]
fn bot_token_is_scrubbed_in_both_its_forms() {
    assert_eq!(
        scrub_telegram_bot_token(
            &format!("GET /bot{BOT_TOKEN}/sendMessage failed for {BOT_TOKEN}"),
            &format!(" {BOT_TOKEN} ")
        ),
        "GET /bot[REDACTED]/sendMessage failed for [REDACTED]"
    );
    assert_eq!(scrub_telegram_bot_token("unchanged", "  "), "unchanged");
}

// ---------------------------------------------------------------- WhatsApp

fn whatsapp(base: &str) -> WhatsAppClient {
    let mut client = WhatsAppClient::new(format!("{base}/"));
    client.tries.first_wait = AT_ONCE;
    client
}

fn variables(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

#[tokio::test]
async fn whatsapp_template_is_nodes_payload_with_named_parameters() -> TestResult {
    let server = FakeServer::start(vec![Answer::json(
        200,
        &json!({ "messages": [{ "id": "wamid.1" }] }),
    )])
    .await?;
    let id = whatsapp(&server.base)
        .send_template_message(
            "access-token",
            " 1098765 ",
            "+15551112222",
            "incident_created",
            "en_US",
            "Incident {{title}} in {{project}}: {{link}}",
            &[
                "title".to_owned(),
                "unused".to_owned(),
                "project".to_owned(),
            ],
            &variables(&[("title", "DB down"), ("project", "Acme")]),
        )
        .await?;
    assert_eq!(id, "wamid.1");
    let request = server.request(0)?;
    assert_eq!(request.path, "/v23.0/1098765/messages");
    assert_eq!(request.header("authorization"), "Bearer access-token");
    assert_eq!(
        request.json()?,
        json!({
            "messaging_product": "whatsapp",
            "recipient_type": "individual",
            "to": "+15551112222",
            "type": "template",
            "template": {
                "name": "incident_created",
                "language": { "code": "en_US" },
                "components": [{
                    "type": "body",
                    "parameters": [
                        { "type": "text", "parameter_name": "title", "text": "DB down" },
                        { "type": "text", "parameter_name": "project", "text": "Acme" }
                    ]
                }]
            }
        })
    );
    Ok(())
}

#[tokio::test]
async fn whatsapp_template_without_variables_has_no_components_and_english() -> TestResult {
    let server = FakeServer::start(vec![Answer::json(200, &json!({}))]).await?;
    let id = whatsapp(&server.base)
        .send_template_message("t", "1", "+1555", "ping", "", "Ping", &[], &HashMap::new())
        .await?;
    assert_eq!(id, "");
    assert_eq!(
        server.request(0)?.json()?["template"],
        json!({ "name": "ping", "language": { "code": "en" } })
    );
    Ok(())
}

#[tokio::test]
async fn whatsapp_variables_are_fitted_to_the_template_limit() -> TestResult {
    let server = FakeServer::start(vec![Answer::json(200, &json!({}))]).await?;
    whatsapp(&server.base)
        .send_template_message(
            "t",
            "1",
            "+1555",
            "incident",
            "en",
            "{{title}}",
            &["title".to_owned()],
            &variables(&[("title", &"x".repeat(3_000))]),
        )
        .await?;
    let sent = server.request(0)?.json()?;
    let text = sent["template"]["components"][0]["parameters"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(utf16_len(text) <= 1_024);
    Ok(())
}

#[tokio::test]
async fn whatsapp_refusal_is_a_provider_error_with_metas_answer() -> TestResult {
    let server = FakeServer::start(vec![Answer::json(
        400,
        &json!({ "error": { "code": 132_001, "message": "Template name does not exist" } }),
    )])
    .await?;
    let error = whatsapp(&server.base)
        .send_template_message("t", "1", "+1555", "nope", "en", "", &[], &HashMap::new())
        .await
        .err()
        .ok_or("refused")?;
    assert!(
        matches!(
            &error,
            MessagingError::Provider {
                provider,
                status_code: 400,
                tries: 1,
                message,
                code: Some(132_001),
            } if provider == "WhatsApp" && message == "Template name does not exist"
        ),
        "{error:?}"
    );
    assert_eq!(
        error.to_string(),
        "WhatsApp returned HTTP 400: Template name does not exist"
    );
    assert_eq!(
        whatsapp_failure_reason(&error).as_deref(),
        Some("meta:132001")
    );
    Ok(())
}

#[tokio::test]
async fn whatsapp_refusal_never_repeats_html_raw_json_or_access_token() -> TestResult {
    let token = "EAAG-secret-whatsapp-token-1234";
    let server = FakeServer::start(vec![
        Answer::new(502, "<html><body>502 Bad Gateway</body></html>"),
        Answer::new(502, "<html><body>502 Bad Gateway</body></html>"),
        Answer::new(502, "<html><body>502 Bad Gateway</body></html>"),
        Answer::json(400, &json!({ "error": { "code": 132_001 } })),
        Answer::json(
            401,
            &json!({ "error": { "code": 190, "message": format!("Invalid token {token}") } }),
        ),
    ])
    .await?;
    let client = whatsapp(&server.base);
    let empty = HashMap::new();
    let send = || client.send_template_message(token, "1", "+1555", "nope", "en", "", &[], &empty);

    let html = send().await.err().ok_or("html refusal")?;
    assert_eq!(provider_error(&html), Some(("WhatsApp", 502, "")));
    assert_eq!(
        html.to_string(),
        "WhatsApp returned HTTP 502 (tried 3 times)."
    );
    assert_eq!(whatsapp_failure_reason(&html).as_deref(), Some("http:502"));

    let no_words = send().await.err().ok_or("json without words")?;
    assert!(
        matches!(
            &no_words,
            MessagingError::Provider {
                status_code: 400,
                message,
                code: Some(132_001),
                ..
            } if message.is_empty()
        ),
        "{no_words:?}"
    );
    assert_eq!(no_words.to_string(), "WhatsApp returned HTTP 400.");

    let echoed = send().await.err().ok_or("token echoed")?;
    assert_eq!(
        provider_error(&echoed),
        Some(("WhatsApp", 401, "Invalid token [redacted]"))
    );
    assert!(!echoed.to_string().contains(token), "{echoed}");
    Ok(())
}

#[tokio::test]
async fn whatsapp_message_that_never_reached_meta_is_sent_again() -> TestResult {
    let refused = refused_url().await?;
    let mut client = WhatsAppClient::new(refused.to_string());
    client.tries.first_wait = A_MOMENT_LATER;
    let late_meta = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        refused.start_server(vec![Answer::json(
            200,
            &json!({ "messages": [{ "id": "wamid.2" }] }),
        )])
    });
    let id = client
        .send_template_message("t", "1", "+1555", "ping", "en", "", &[], &HashMap::new())
        .await?;
    assert_eq!(id, "wamid.2");
    assert_eq!(late_meta.await??.hits(), 1);
    Ok(())
}

#[tokio::test]
async fn unreachable_meta_is_a_transport_error() -> TestResult {
    let error = whatsapp(&refused_url().await?)
        .send_template_message("t", "1", "+1555", "ping", "en", "", &[], &HashMap::new())
        .await
        .err()
        .ok_or("unreachable")?;
    assert!(matches!(error, MessagingError::NotReached(_)));
    Ok(())
}

#[test]
fn whatsapp_is_graph_facebook_com_and_signed_by_the_app_secret() {
    assert_eq!(
        WhatsAppClient::default().base_url,
        "https://graph.facebook.com"
    );
    let body = br#"{"entry":[]}"#;
    let signature = sign_oneuptime_webhook("app-secret", body);
    assert!(verify_whatsapp_signature("app-secret", body, &signature));
    assert!(!verify_whatsapp_signature("other", body, &signature));
}

// ---------------------------------------------------------------- Discord

#[test]
fn discord_webhook_urls_are_discords_own() {
    for valid in [
        "https://discord.com/api/webhooks/1/abc",
        " https://DiscordApp.com/api/webhooks/1/abc ",
        "https://ptb.discord.com/api/webhooks/1/abc",
        "https://canary.discord.com/api/webhooks/1/abc",
        "https://ptb.discordapp.com/api/webhooks/1/abc",
        "https://canary.discordapp.com/api/webhooks/1/abc",
        "https://discord.com/api/v10/webhooks/1/abc",
    ] {
        assert!(is_valid_discord_webhook_url(valid), "{valid}");
    }
    for invalid in [
        "not a url",
        "http://discord.com/api/webhooks/1/abc",
        "https://discord.com:8443/api/webhooks/1/abc",
        "https://user@discord.com/api/webhooks/1/abc",
        "https://:pass@discord.com/api/webhooks/1/abc",
        "https://evil.example/api/webhooks/1/abc",
        "https://discord.com.evil.example/api/webhooks/1/abc",
        "https://discord.com/api/channels/1",
        "https://discord.com/api/v10/channels/1",
        "https://discord.com/api/v/webhooks/1/abc",
        "https://discord.com/api/latest/webhooks/1/abc",
    ] {
        assert!(!is_valid_discord_webhook_url(invalid), "{invalid}");
    }
}

#[tokio::test]
async fn discord_message_is_posted_as_content_fitted_to_2000_characters() -> TestResult {
    let server = FakeServer::start(vec![Answer::new(204, "")]).await?;
    send_discord_webhook(&server.base, &"word ".repeat(1_000), false).await?;
    let sent = server.request(0)?.json()?;
    let content = sent["content"].as_str().unwrap_or_default();
    assert!(utf16_len(content) <= MAX_DISCORD_MESSAGE_LENGTH);
    assert!(content.ends_with(TRUNCATED_TEXT_NOTE));
    Ok(())
}

#[tokio::test]
async fn discord_refusal_is_a_provider_error() -> TestResult {
    let server = FakeServer::start(vec![
        Answer::json(404, &json!({ "message": "Unknown Webhook", "code": 10015 })),
        Answer::new(502, "<html>Bad Gateway</html>"),
        Answer::json(400, &json!({ "code": 50006 })),
    ])
    .await?;
    let json_err = send_discord_webhook(&server.base, "hi", false)
        .await
        .err()
        .ok_or("refused")?;
    assert_eq!(
        provider_error(&json_err),
        Some(("Discord", 404, "Unknown Webhook"))
    );

    let html_err = send_discord_webhook(&server.base, "hi", false)
        .await
        .err()
        .ok_or("html refused")?;
    assert_eq!(provider_error(&html_err), Some(("Discord", 502, "")));
    assert_eq!(html_err.to_string(), "Discord returned HTTP 502.");

    let no_words = send_discord_webhook(&server.base, "hi", false)
        .await
        .err()
        .ok_or("json without words")?;
    assert_eq!(provider_error(&no_words), Some(("Discord", 400, "")));
    assert_eq!(no_words.to_string(), "Discord returned HTTP 400.");
    Ok(())
}

#[tokio::test]
async fn discord_url_is_checked_before_anything_is_sent() -> TestResult {
    let server = FakeServer::start(vec![Answer::new(204, "")]).await?;
    let error = send_discord_webhook(&server.base, "hi", true)
        .await
        .err()
        .ok_or("refused")?;
    assert!(matches!(error, MessagingError::Validation(_)));
    assert_eq!(server.hits(), 0);
    let unreachable = send_discord_webhook(&refused_url().await?, "hi", false).await;
    assert!(matches!(unreachable, Err(MessagingError::NotReached(_))));
    Ok(())
}
