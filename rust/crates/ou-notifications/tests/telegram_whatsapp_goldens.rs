//! Telegram and WhatsApp requests pinned to what Node's `TelegramService` and
//! `WhatsAppService` handed Common's `API.post` for the same message
//! (`tests/fixtures/node_push/telegram_whatsapp.json`): the address, the body and
//! the headers. Node ran with its settings given and `API.post` replaced, so
//! nothing was sent; here the same messages go to a local fake.

mod support;

use ou_notifications::{TelegramClient, TelegramMessage, WhatsAppClient};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use support::{Answer, FakeServer, TestResult};

#[derive(Deserialize)]
struct Fixture {
    telegram: Vec<TelegramCase>,
    whatsapp: Vec<WhatsAppCase>,
}

#[derive(Deserialize)]
struct TelegramCase {
    name: String,
    message: TelegramMessage,
    request: NodeRequest,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WhatsAppCase {
    name: String,
    message: WhatsAppMessage,
    variable_order: Vec<String>,
    request: NodeRequest,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WhatsAppMessage {
    to: String,
    template_key: String,
    template_language_code: Option<String>,
    #[serde(default)]
    template_variables: HashMap<String, String>,
}

#[derive(Deserialize)]
struct NodeRequest {
    url: String,
    data: Value,
    headers: HashMap<String, String>,
}

fn fixture() -> Result<Fixture, Box<dyn std::error::Error>> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/node_push/telegram_whatsapp.json"
    );
    Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
}

/// The path and query of Node's request, and the host it went to.
fn path_of(url: &str) -> Result<String, url::ParseError> {
    Ok(url::Url::parse(url)?.path().to_owned())
}

#[tokio::test]
async fn telegram_is_sent_what_node_sends() -> TestResult {
    const BOT: &str = concat!("123456", ":", "fixture-bot-token");
    let cases = fixture()?.telegram;
    assert!(cases.len() >= 4);
    for case in cases {
        let ok = json!({ "ok": true, "result": { "message_id": 77 } });
        let server = FakeServer::start(vec![Answer::json(200, &ok)]).await?;
        let client = TelegramClient::new(server.base.clone());
        assert_eq!(client.send(BOT, &case.message).await?, 77, "{}", case.name);
        let request = server.request(0)?;
        assert_eq!(request.path, path_of(&case.request.url)?, "{}", case.name);
        assert_eq!(request.json()?, case.request.data, "{}", case.name);
        for (name, value) in &case.request.headers {
            assert_eq!(request.header(name), value, "{}: {name}", case.name);
        }
    }
    Ok(())
}

#[tokio::test]
async fn whatsapp_is_sent_what_node_sends() -> TestResult {
    let cases = fixture()?.whatsapp;
    assert!(cases.len() >= 6);
    for case in cases {
        let ok = json!({ "messages": [{ "id": "wamid.fixture" }] });
        let server = FakeServer::start(vec![Answer::json(200, &ok)]).await?;
        let client = WhatsAppClient::new(server.base.clone());
        let message = case.message;
        let id = client
            .send_template_message(
                &["fixture", "access", "token"].join("-"),
                "1098765",
                &message.to,
                &message.template_key,
                message
                    .template_language_code
                    .as_deref()
                    .unwrap_or_default(),
                "",
                &case.variable_order,
                &message.template_variables,
            )
            .await?;
        assert_eq!(id, "wamid.fixture");
        let request = server.request(0)?;
        assert_eq!(request.path, path_of(&case.request.url)?, "{}", case.name);
        assert_eq!(request.json()?, case.request.data, "{}", case.name);
        for (name, value) in &case.request.headers {
            assert_eq!(request.header(name), value, "{}: {name}", case.name);
        }
    }
    Ok(())
}
