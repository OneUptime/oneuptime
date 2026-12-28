//! Setting the server's Telegram bot up in the Admin Dashboard: what the administrator is told of
//! a test message that Telegram refuses, of a token that is none, and of the address Telegram
//! sends the bot's messages to (#17270).

use std::error::Error;
use std::sync::Arc;

use axum::http::StatusCode;
use axum::Router;
use ou_notifications::messaging_push::TelegramClient;
use ou_notifications::router::NotificationRouterState;
use ou_notifications::{set_installation_brand, InstallationBrand};
use serde_json::{json, Value};

use crate::router_support::{
    post_json_with_headers, router, FakeProvider, Reply, TestAuthFixture, TestResult,
};
use crate::support::refused_url;

const BOT_TOKEN: &str = "123456789:ABCdefGhIJKlmnoPQRstuVWxyz-0123456789";

/// A server with this bot, which reaches Telegram at `telegram`.
struct Server {
    app: Router,
    admin: TestAuthFixture,
}

impl Server {
    fn reaching(telegram: &str) -> Result<Self, Box<dyn Error>> {
        let admin = TestAuthFixture::build()?;
        let mut client = TelegramClient::new(telegram);
        client.tries.begins_within = std::time::Duration::ZERO;
        let state = NotificationRouterState {
            telegram_bot_token: Some(BOT_TOKEN.to_owned()),
            telegram_client: Some(Arc::new(client)),
            twilio_public_base_url: "https://oneuptime.example.com/".to_owned(),
            ..NotificationRouterState::default()
        }
        .with_auth_resolver(admin.resolver.clone());
        Ok(Self {
            app: router(state),
            admin,
        })
    }

    async fn ask(&self, path: &str, body: &Value) -> Result<Reply, Box<dyn Error>> {
        let headers = self.admin.master_admin_headers();
        let headers: Vec<(&str, &str)> = headers
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .collect();
        post_json_with_headers(&self.app, path, &headers, body).await
    }

    /// What is said of a request that is refused.
    async fn refusal(&self, path: &str, body: &Value) -> Result<String, Box<dyn Error>> {
        let reply = self.ask(path, body).await?;
        let status = StatusCode::BAD_REQUEST;
        assert_eq!(reply.status, status, "{path}: {}", reply.text());
        let said = reply.json()?["error"].as_str().map(str::to_owned);
        Ok(said.ok_or("no reason")?)
    }
}

#[tokio::test]
async fn a_refused_test_message_is_answered_with_telegrams_reason() -> TestResult {
    for (status, description, said) in [
        (400, "Bad Request: chat not found", None),
        (401, "Unauthorized", None),
        (403, "Forbidden: bot was blocked by the user", None),
        (429, "Too Many Requests: retry after 5", None),
        (
            400,
            "Bad Request: no bot 123456789:ABCdefGhIJKlmnoPQRstuVWxyz-0123456789",
            Some("Bad Request: no bot [REDACTED]"),
        ),
        (502, "", Some("Failed to send Telegram message.")),
    ] {
        let answer = if description.is_empty() {
            "<html>Bad Gateway</html>".to_owned()
        } else {
            json!({ "ok": false, "error_code": status, "description": description }).to_string()
        };
        let telegram = FakeProvider::start(StatusCode::from_u16(status)?, &answer).await?;
        let server = Server::reaching(&telegram.base_url)?;
        let body = json!({ "toChatId": "777" });
        let told = server.refusal("/telegram/test", &body).await?;
        assert_eq!(told, said.unwrap_or(description), "HTTP {status}");
    }
    Ok(())
}

#[tokio::test]
async fn a_test_message_is_from_the_installation() -> TestResult {
    let taken = r#"{"ok":true,"result":{"message_id":1}}"#;
    for (own_name, from) in [
        (None, "OneUptime"),
        (Some("Acme & Sons"), "Acme &amp; Sons"),
    ] {
        set_installation_brand(Arc::new(move || InstallationBrand {
            product_name: own_name.map(str::to_owned),
            ..InstallationBrand::default()
        }));
        let telegram = FakeProvider::start(StatusCode::OK, taken).await?;
        let server = Server::reaching(&telegram.base_url)?;
        let reply = server
            .ask("/telegram/test", &json!({ "toChatId": "777" }))
            .await?;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        let sent = telegram.single_request()?.json()?;
        let text = sent["text"].as_str().ok_or("no text")?;
        let title = format!("🧪 <b>Test notification from {from}</b>\n");
        assert!(text.starts_with(&title), "{text}");
        assert_eq!(text.contains("OneUptime"), own_name.is_none(), "{text}");
    }
    Ok(())
}

#[tokio::test]
async fn a_token_that_is_none_is_refused_and_telegram_is_not_asked() -> TestResult {
    let telegram = FakeProvider::start(
        StatusCode::OK,
        r#"{"ok":true,"result":{"id":1,"username":"oneuptime_bot"}}"#,
    )
    .await?;
    let server = Server::reaching(&telegram.base_url)?;
    for token in [
        "abc",
        "123:ABC",
        "12345:ABCdefGhIJKlmnoPQRstuVWxyz-0123456789",
    ] {
        for path in ["/telegram/connect", "/telegram/verify-bot"] {
            let said = server.refusal(path, &json!({ "botToken": token })).await?;
            assert_eq!(said, "That does not look like a Telegram bot token. Paste the token @BotFather gave you (digits, a colon, then letters and numbers).");
        }
    }
    assert!(telegram.requests().is_empty());
    let token = json!({ "botToken": format!(" {BOT_TOKEN} ") });
    let verified = server.ask("/telegram/verify-bot", &token).await?;
    assert_eq!(verified.json()?["botUsername"], "oneuptime_bot");

    // One that is written right, but which Telegram does not know.
    for status in [StatusCode::UNAUTHORIZED, StatusCode::NOT_FOUND] {
        let answer = r#"{"ok":false,"description":"Unauthorized"}"#;
        let telegram = FakeProvider::start(status, answer).await?;
        let server = Server::reaching(&telegram.base_url)?;
        for path in ["/telegram/connect", "/telegram/verify-bot"] {
            let said = server.refusal(path, &token).await?;
            assert_eq!(said, "Telegram did not accept this bot token. Check that you copied the full token from @BotFather.");
        }
    }
    Ok(())
}

#[tokio::test]
async fn the_webhook_is_registered_at_the_address_of_the_docs_and_without_a_password() -> TestResult
{
    let telegram = FakeProvider::start(StatusCode::OK, r#"{"ok":true,"result":true}"#).await?;
    let server = Server::reaching(&telegram.base_url)?;
    for (address, said) in [
        (
            "https://ada:a-password@oneuptime.example.com/hook",
            "Webhook URL must not include embedded credentials.",
        ),
        (
            "http://oneuptime.example.com/hook",
            "Telegram webhooks require an HTTPS URL. Turn on Poll Telegram for Messages instead, or configure HTTPS for your OneUptime server.",
        ),
        (
            "oneuptime",
            "Webhook URL must be a valid HTTPS address (for example, https://status.example.com/api/notification/telegram/webhook).",
        ),
    ] {
        let body = json!({ "webhookUrl": address });
        let told = server.refusal("/telegram/register-webhook", &body).await?;
        assert_eq!(told, said, "{address}");
    }
    assert!(telegram.requests().is_empty());

    let path = "/telegram/register-webhook";
    let reply = server.ask(path, &json!({})).await?;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    let documented = "https://oneuptime.example.com/api/notification/telegram/webhook";
    assert_eq!(reply.json()?["webhookUrl"], documented);
    assert_eq!(telegram.single_request()?.json()?["url"], documented);
    Ok(())
}

#[tokio::test]
async fn a_telegram_that_is_not_reached_is_said() -> TestResult {
    let nobody = refused_url().await?;
    let server = Server::reaching(&nobody.to_string())?;
    for (path, body) in [
        ("/telegram/test", json!({ "toChatId": "777" })),
        ("/telegram/verify-bot", json!({})),
        ("/telegram/register-webhook", json!({})),
        ("/telegram/webhook-info", json!({})),
    ] {
        let said = server.refusal(path, &body).await?;
        assert_eq!(said, "Could not reach Telegram. Check that this server can connect to api.telegram.org over HTTPS and try again.", "{path}");
    }
    Ok(())
}
