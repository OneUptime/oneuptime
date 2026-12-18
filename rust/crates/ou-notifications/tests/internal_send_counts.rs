//! The notification service's internal send routes count what they send for OneUptime
//! Health > Delivery (#15398), as the Node release's services each counted it
//! (`NotificationDeliveryMetrics.measureDispatch`): the channel, whose account it went out
//! on, whether it paged someone on call, the project, and the provider's code when it failed.
//! Each provider is faked on 127.0.0.1, and the counts are read back from the Valkey every
//! test shares, under keys of this test's own.

mod router_support;

use axum::http::StatusCode;
use ou_delivery_ledger::{DeliveryChannel, DeliveryConfig};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::messaging_push::{TelegramClient, WhatsAppClient};
use ou_notifications::router::NotificationRouterState;
use ou_notifications::slack::SlackClient;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use ou_notifications::voice_sms::TwilioClient;
use router_support::{
    counted_fields, failed_projects, post_json, router, FakeProvider, OwnLedger, TestResult,
};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

// concat! keeps GitHub's secret scanning from reading this test value as a real account SID.
const ACCOUNT_SID: &str = concat!("AC", "0123456789abcdef0123456789abcdef");
const PROJECT_ID: &str = "7f0d3c4e-2c8a-4f7b-9b1d-5e6f7a8b9c0d";

/// Every internal send route counts each message it sends - sent, or failed with its
/// provider's code - on whose account it went out: the server's Twilio account, a project's
/// own (`customTwilioConfig`), the server's WhatsApp account and Telegram bot, the project's
/// webhook endpoint and workspace connections. A route with nothing to send through counts
/// the message failed.
#[tokio::test]
async fn every_internal_send_route_counts_what_it_sends() -> TestResult {
    let Some(ledger) = OwnLedger::install().await? else {
        return Ok(());
    };
    let twilio = FakeProvider::start(StatusCode::CREATED, r#"{"sid":"SM42"}"#).await?;
    let refusing_twilio = FakeProvider::start(
        StatusCode::BAD_REQUEST,
        r#"{"code":21610,"message":"Attempt to send to unsubscribed recipient"}"#,
    )
    .await?;
    let meta = FakeProvider::start(StatusCode::OK, r#"{"messages":[{"id":"wamid.1"}]}"#).await?;
    let telegram =
        FakeProvider::start(StatusCode::OK, r#"{"ok":true,"result":{"message_id":77}}"#).await?;
    let receiver = FakeProvider::start(StatusCode::OK, "{}").await?;
    let slack = FakeProvider::start(
        StatusCode::OK,
        r#"{"ok":true,"ts":"1700000001.000200","channel":"C0123"}"#,
    )
    .await?;
    let teams = FakeProvider::start(StatusCode::CREATED, r#"{"id":"activity-1"}"#).await?;
    let refusing_teams = FakeProvider::start(
        StatusCode::FORBIDDEN,
        r#"{"error":{"code":"BotNotInConversationRoster","message":"The bot is not part of the conversation roster."}}"#,
    )
    .await?;
    let mut policy = SsrfPolicy::default();
    policy
        .allowlist
        .push(AllowlistEntry::parse("127.0.0.1").ok_or("allowlist entry")?);
    let app = router(NotificationRouterState {
        twilio_client: Some(Arc::new(TwilioClient::new(
            ACCOUNT_SID,
            "twilio-auth-token",
            "+15550001111",
            Some(twilio.base_url.clone()),
        ))),
        twilio_api_base_url_override: Some(refusing_twilio.base_url.clone()),
        whatsapp_client: Some(Arc::new(WhatsAppClient::new(&meta.base_url))),
        whatsapp_access_token: Some("EAAG-access-token".to_owned()),
        whatsapp_phone_number_id: Some("1098765432".to_owned()),
        telegram_client: Some(Arc::new(TelegramClient::new(&telegram.base_url))),
        telegram_bot_token: Some("123456:ABC-token".to_owned()),
        webhook_ssrf_policy: policy,
        webhook_retry_delays: [Duration::from_millis(1), Duration::from_millis(1)],
        slack_client: Some(Arc::new(SlackClient::new(slack.base_url.clone(), false))),
        slack_bot_token: Some("xoxb-bot-token".to_owned()),
        teams_client: Some(Arc::new(MicrosoftTeamsClient::new(
            MicrosoftTeamsCloud::Commercial,
            false,
        ))),
        teams_bot_token: Some("bot-access-token".to_owned()),
        ..NotificationRouterState::default()
    });

    // An SMS on the server's account, and one on a project's own that Twilio refused, of an
    // on-call page.
    let sent = post_json(
        &app,
        "/sms/send",
        &json!({ "to": "+15557654321", "body": "Checkout API is down", "projectId": PROJECT_ID }),
    )
    .await?;
    assert_eq!(sent.status, StatusCode::OK);
    let refused = post_json(
        &app,
        "/sms/send",
        &json!({
            "to": "+15557654321",
            "body": "Checkout API is down",
            "projectId": PROJECT_ID,
            "userOnCallLogTimelineId": "1b2c3d4e-0000-4000-8000-000000000001",
            "customTwilioConfig": {
                "accountSid": "ACproject",
                "authToken": "project-token",
                "primaryPhoneNumber": "+15550002222"
            }
        }),
    )
    .await?;
    assert_eq!(refused.status, StatusCode::INTERNAL_SERVER_ERROR);
    // A call on the server's account.
    let called = post_json(
        &app,
        "/call/make-call",
        &json!({ "to": "+15557654321", "steps": [{ "type": "say", "message": "Down" }], "projectId": PROJECT_ID }),
    )
    .await?;
    assert_eq!(called.status, StatusCode::OK);
    // WhatsApp and Telegram on the server's own accounts.
    let whatsapp = post_json(
        &app,
        "/whatsapp/send",
        &json!({ "to": "+15557654321", "template_name": "oneuptime_alert", "template_text": "Alert", "projectId": PROJECT_ID }),
    )
    .await?;
    assert_eq!(whatsapp.status, StatusCode::OK);
    let telegram_sent = post_json(
        &app,
        "/telegram/send",
        &json!({ "chat_id": "-1001", "text": "Down", "projectId": PROJECT_ID }),
    )
    .await?;
    assert_eq!(telegram_sent.status, StatusCode::OK);
    // A webhook on its own endpoint.
    let hooked = post_json(
        &app,
        "/webhook/send",
        &json!({ "url": format!("{}/hook", receiver.base_url), "payload": { "incident": "INC-7" }, "projectId": PROJECT_ID }),
    )
    .await?;
    assert_eq!(hooked.status, StatusCode::OK);
    // Slack and Microsoft Teams on the project's workspace connections.
    let slacked = post_json(
        &app,
        "/api/slack/send",
        &json!({ "channel": "C0123", "title": "Incident #7", "markdown": "Down", "projectId": PROJECT_ID }),
    )
    .await?;
    assert_eq!(slacked.status, StatusCode::OK);
    let teamed = post_json(
        &app,
        "/api/microsoft-teams/send",
        &json!({
            "service_url": teams.base_url,
            "conversation_id": "19:incident-room@thread.tacv2",
            "title": "Incident #7",
            "markdown": "Down",
            "projectId": PROJECT_ID
        }),
    )
    .await?;
    assert_eq!(teamed.status, StatusCode::OK, "{}", teamed.text());
    // Teams refusing a card: failed, with the HTTP status it answered.
    let teams_refused = post_json(
        &app,
        "/api/microsoft-teams/send",
        &json!({
            "service_url": refusing_teams.base_url,
            "conversation_id": "19:incident-room@thread.tacv2",
            "title": "Incident #7",
            "markdown": "Down",
            "projectId": PROJECT_ID
        }),
    )
    .await?;
    assert_eq!(teams_refused.status, StatusCode::INTERNAL_SERVER_ERROR);

    let read = ledger.counted(9).await?;
    assert_eq!(
        counted_fields(&read),
        vec![
            ("call|server|0|sent|".to_string(), 1),
            ("microsoft_teams|project|0|failed|http:403".to_string(), 1),
            ("microsoft_teams|project|0|sent|".to_string(), 1),
            ("slack|project|0|sent|".to_string(), 1),
            ("sms|project|1|failed|twilio:21610".to_string(), 1),
            ("sms|server|0|sent|".to_string(), 1),
            ("telegram|server|0|sent|".to_string(), 1),
            ("webhook|project|0|sent|".to_string(), 1),
            ("whatsapp|server|0|sent|".to_string(), 1),
        ]
    );
    // The project the refused SMS was for is one a failure reached.
    assert_eq!(
        failed_projects(&read, DeliveryChannel::Sms, DeliveryConfig::Project),
        1
    );
    Ok(())
}

/// A route with nothing to send through counts the message failed, on the server's account:
/// the Node release's services threw, and their dispatch counted the failure.
#[tokio::test]
async fn a_route_with_nothing_to_send_through_counts_the_message_failed() -> TestResult {
    let Some(ledger) = OwnLedger::install().await? else {
        return Ok(());
    };
    let app = router(NotificationRouterState::default());
    for (path, body) in [
        (
            "/sms/send",
            json!({ "to": "+15557654321", "body": "Down", "projectId": PROJECT_ID }),
        ),
        (
            "/call/make-call",
            json!({ "to": "+15557654321", "steps": [{ "type": "hangup" }], "projectId": PROJECT_ID }),
        ),
        (
            "/telegram/send",
            json!({ "chat_id": "-1001", "text": "Down", "projectId": PROJECT_ID }),
        ),
        (
            "/whatsapp/send",
            json!({ "to": "+15557654321", "projectId": PROJECT_ID }),
        ),
    ] {
        let reply = post_json(&app, path, &body).await?;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{path}");
    }
    // A request that names nothing to send is refused, and counts nothing.
    let refused = post_json(&app, "/sms/send", &json!({ "body": "Down" })).await?;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);

    let read = ledger.counted(4).await?;
    assert_eq!(
        counted_fields(&read),
        vec![
            ("call|server|0|failed|".to_string(), 1),
            ("sms|server|0|failed|".to_string(), 1),
            ("telegram|server|0|failed|".to_string(), 1),
            ("whatsapp|server|0|failed|".to_string(), 1),
        ]
    );
    Ok(())
}
