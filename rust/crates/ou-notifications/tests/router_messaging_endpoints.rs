//! The notification router's Telegram, WhatsApp, outgoing webhook, Expo push
//! relay and server test endpoints, with the providers faked on 127.0.0.1.

mod router_support;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::Utc;
use ou_http_kit::sign_oneuptime_webhook;
use ou_notifications::messaging_push::{ExpoPushClient, WhatsAppClient, WhatsAppDeliveryStatus};
use ou_notifications::router::{notification_router, NotificationRouterState};
use router_support::{post_json, router, send, FakeProvider, Reply, TestResult};
use serde_json::{json, Value};
use std::sync::Arc;

// ----------------------------------------------------------------------------
// Telegram
// ----------------------------------------------------------------------------

/// A webhook secret as Node mints one: 32 to 100 characters of `[A-Za-z0-9_-]`.
const TELEGRAM_SECRET: &str = "tg_secret_0123456789abcdefghijklmnopqrstuvwxyz";

async fn telegram_update(
    configured_secret: Option<&str>,
    presented_secret: Option<&str>,
    body: &str,
) -> Result<Reply, Box<dyn std::error::Error>> {
    let app = router(NotificationRouterState {
        telegram_webhook_secret: configured_secret.map(str::to_owned),
        ..NotificationRouterState::default()
    });
    let mut request = Request::builder()
        .method("POST")
        .uri("/api/notification/telegram/webhook")
        .header("content-type", "application/json");
    if let Some(secret) = presented_secret {
        request = request.header("x-telegram-bot-api-secret-token", secret);
    }
    send(&app, request.body(Body::from(body.to_owned()))?).await
}

#[tokio::test]
async fn telegram_webhook_takes_an_update_carrying_the_configured_secret() -> TestResult {
    let reply = telegram_update(
        Some(TELEGRAM_SECRET),
        Some(TELEGRAM_SECRET),
        r#"{"update_id":42,"message":{"text":"/start"}}"#,
    )
    .await?;

    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.json()?, json!({ "ok": true, "update_id": 42 }));
    Ok(())
}

#[tokio::test]
async fn telegram_webhook_refuses_an_update_without_the_secret_before_reading_it() -> TestResult {
    for presented in [None, Some("tg_secret_wrong"), Some("")] {
        let reply = telegram_update(Some(TELEGRAM_SECRET), presented, "not json").await?;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{presented:?}");
        assert_eq!(reply.error()?, "invalid telegram secret token");
    }
    Ok(())
}

#[tokio::test]
async fn telegram_webhook_is_disabled_while_no_strong_secret_is_configured() -> TestResult {
    // Neither an unset secret nor a weak one turns authentication off.
    for configured in [None, Some("tg-sec"), Some("   ")] {
        let reply = telegram_update(configured, configured, r#"{"update_id":1}"#).await?;
        assert_eq!(
            reply.status,
            StatusCode::SERVICE_UNAVAILABLE,
            "{configured:?}"
        );
        assert_eq!(reply.error()?, "telegram webhook secret not configured");
    }
    Ok(())
}

#[tokio::test]
async fn telegram_webhook_refuses_an_authenticated_body_that_is_not_json() -> TestResult {
    let reply = telegram_update(Some(TELEGRAM_SECRET), Some(TELEGRAM_SECRET), "update=1").await?;

    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(reply.error()?, "invalid json");
    Ok(())
}

// ----------------------------------------------------------------------------
// WhatsApp
// ----------------------------------------------------------------------------

const WHATSAPP_APP_SECRET: &str = "meta-app-secret";

fn whatsapp_send_body() -> Value {
    json!({
        "phone_number_id": "1098765432",
        "access_token": "EAAG-access-token",
        "to": "+15557654321",
        "template_name": "oneuptime_alert",
        "language_code": "en_US",
        "template_text": "Alert: {{1}}",
        "ordered_param_names": ["title"],
        "variables": { "title": "Checkout API is down" }
    })
}

#[tokio::test]
async fn whatsapp_send_authenticates_with_the_access_token_at_the_phone_number_id() -> TestResult {
    let meta = FakeProvider::start(StatusCode::OK, r#"{"messages":[{"id":"wamid.1"}]}"#).await?;
    let state = Arc::new(NotificationRouterState {
        whatsapp_client: Some(Arc::new(WhatsAppClient::new(&meta.base_url))),
        ..NotificationRouterState::default()
    });
    let app = notification_router(Arc::clone(&state));

    let reply = post_json(&app, "/whatsapp/send", &whatsapp_send_body()).await?;

    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.json()?, json!({ "message_id": "wamid.1" }));
    let request = meta.single_request()?;
    // The access token authenticates; it must never travel in the URL.
    assert_eq!(request.path, "/v23.0/1098765432/messages");
    assert_eq!(
        request.header("authorization"),
        Some("Bearer EAAG-access-token")
    );
    let payload = request.json()?;
    assert_eq!(payload["to"], "+15557654321");
    assert_eq!(payload["template"]["name"], "oneuptime_alert");
    assert_eq!(
        payload["template"]["components"][0]["parameters"][0]["text"],
        "Checkout API is down"
    );
    assert_eq!(
        state.whatsapp_statuses.lock().get("wamid.1").copied(),
        Some(WhatsAppDeliveryStatus::Sent)
    );
    Ok(())
}

async fn whatsapp_verify(
    configured: Option<&str>,
    query: &str,
) -> Result<Reply, Box<dyn std::error::Error>> {
    let app = router(NotificationRouterState {
        whatsapp_verify_token: configured.map(str::to_owned),
        ..NotificationRouterState::default()
    });
    let request = Request::builder()
        .method("GET")
        .uri(format!("/whatsapp/webhook?{query}"))
        .body(Body::empty())?;
    send(&app, request).await
}

#[tokio::test]
async fn whatsapp_verification_echoes_the_challenge_for_the_configured_token() -> TestResult {
    let reply = whatsapp_verify(
        Some("verify-me"),
        "hub.mode=subscribe&hub.verify_token=verify-me&hub.challenge=1158201444",
    )
    .await?;

    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.text(), "1158201444");
    Ok(())
}

#[tokio::test]
async fn whatsapp_verification_with_a_wrong_or_unconfigured_token_is_403() -> TestResult {
    let cases = [
        (
            Some("verify-me"),
            "hub.mode=subscribe&hub.verify_token=guess&hub.challenge=1",
        ),
        (Some("verify-me"), "hub.mode=subscribe&hub.challenge=1"),
        (None, "hub.mode=subscribe&hub.verify_token=&hub.challenge=1"),
        (
            Some("  "),
            "hub.mode=subscribe&hub.verify_token=%20&hub.challenge=1",
        ),
    ];
    for (configured, query) in cases {
        let reply = whatsapp_verify(configured, query).await?;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{query}");
        assert_eq!(reply.error()?, "whatsapp verification failed");
    }
    Ok(())
}

#[tokio::test]
async fn whatsapp_verification_that_is_not_a_subscribe_challenge_is_400() -> TestResult {
    for query in [
        "hub.mode=unsubscribe&hub.verify_token=verify-me&hub.challenge=1",
        "hub.mode=subscribe&hub.verify_token=verify-me",
        "hub.mode=subscribe&hub.verify_token=verify-me&hub.challenge=",
    ] {
        let reply = whatsapp_verify(Some("verify-me"), query).await?;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{query}");
        assert_eq!(
            reply.error()?,
            "not a whatsapp webhook verification request"
        );
    }
    Ok(())
}

/// A Meta webhook event carrying `statuses` where Meta puts them.
fn meta_status_event(statuses: Value) -> String {
    json!({
        "object": "whatsapp_business_account",
        "entry": [{
            "id": "WABA-1",
            "changes": [
                { "field": "messages", "value": { "messaging_product": "whatsapp", "statuses": statuses } },
                { "field": "message_template_status_update", "value": { "event": "APPROVED" } }
            ]
        }]
    })
    .to_string()
}

async fn post_whatsapp_event(
    state: &Arc<NotificationRouterState>,
    body: &str,
    signature: Option<String>,
) -> Result<Reply, Box<dyn std::error::Error>> {
    let app = notification_router(Arc::clone(state));
    let mut request = Request::builder()
        .method("POST")
        .uri("/whatsapp/webhook")
        .header("content-type", "application/json");
    if let Some(signature) = signature {
        request = request.header("x-hub-signature-256", signature);
    }
    send(&app, request.body(Body::from(body.to_owned()))?).await
}

fn signed(body: &str) -> Option<String> {
    Some(sign_oneuptime_webhook(WHATSAPP_APP_SECRET, body.as_bytes()))
}

fn whatsapp_state(known: &[(&str, WhatsAppDeliveryStatus)]) -> Arc<NotificationRouterState> {
    let state = NotificationRouterState {
        whatsapp_app_secret: Some(WHATSAPP_APP_SECRET.to_owned()),
        ..NotificationRouterState::default()
    };
    state
        .whatsapp_statuses
        .lock()
        .extend(known.iter().map(|(id, status)| ((*id).to_owned(), *status)));
    Arc::new(state)
}

#[tokio::test]
async fn whatsapp_event_advances_known_messages_and_never_downgrades_them() -> TestResult {
    use WhatsAppDeliveryStatus::{Delivered, Read, Sent};
    let state = whatsapp_state(&[("wamid.a", Sent), ("wamid.b", Read), ("wamid.c", Delivered)]);
    let body = meta_status_event(json!([
        { "id": "wamid.a", "status": "delivered", "timestamp": "1765500000" },
        { "id": "wamid.b", "status": "delivered", "timestamp": "1765500000" },
        { "id": "wamid.c", "status": "read", "timestamp": "1765500000" },
        { "id": "wamid.a", "status": "deleted" },
        { "status": "read" }
    ]));

    let reply = post_whatsapp_event(&state, &body, signed(&body)).await?;

    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.json()?, json!({ "ok": true, "updated": 2 }));
    let statuses = state.whatsapp_statuses.lock().clone();
    assert_eq!(statuses.get("wamid.a"), Some(&Delivered));
    assert_eq!(statuses.get("wamid.b"), Some(&Read));
    assert_eq!(statuses.get("wamid.c"), Some(&Read));
    Ok(())
}

#[tokio::test]
async fn whatsapp_event_of_another_object_or_shape_changes_nothing() -> TestResult {
    let state = whatsapp_state(&[("wamid.a", WhatsAppDeliveryStatus::Sent)]);
    let page_event = json!({
        "object": "page",
        "entry": [{ "changes": [{ "value": { "statuses": [{ "id": "wamid.a", "status": "read" }] } }] }]
    })
    .to_string();
    let top_level_statuses =
        json!({ "statuses": [{ "id": "wamid.a", "status": "read" }] }).to_string();

    for body in [page_event, top_level_statuses] {
        let reply = post_whatsapp_event(&state, &body, signed(&body)).await?;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.json()?, json!({ "ok": true, "updated": 0 }));
    }
    assert_eq!(
        state.whatsapp_statuses.lock().get("wamid.a").copied(),
        Some(WhatsAppDeliveryStatus::Sent)
    );
    Ok(())
}

#[tokio::test]
async fn whatsapp_event_asks_meta_again_for_a_recent_status_of_an_unknown_message() -> TestResult {
    let now = Utc::now().timestamp();
    // Meta sends the timestamp as a string; a number is read too.
    for timestamp in [json!(now.to_string()), json!(now - 30)] {
        let state = whatsapp_state(&[("wamid.known", WhatsAppDeliveryStatus::Sent)]);
        let body = meta_status_event(json!([
            { "id": "wamid.not-yet-logged", "status": "sent", "timestamp": timestamp },
            { "id": "wamid.known", "status": "delivered", "timestamp": timestamp }
        ]));

        let reply = post_whatsapp_event(&state, &body, signed(&body)).await?;

        assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE, "{timestamp}");
        assert_eq!(reply.json()?, json!({ "retry": true, "updated": 1 }));
        // The statuses Meta will send again change nothing then; the known one is applied now.
        assert_eq!(
            state.whatsapp_statuses.lock().get("wamid.known").copied(),
            Some(WhatsAppDeliveryStatus::Delivered)
        );
    }
    Ok(())
}

#[tokio::test]
async fn whatsapp_event_does_not_ask_again_for_an_old_or_undated_unknown_status() -> TestResult {
    let an_hour_ago = Utc::now().timestamp() - 3600;
    let timestamps = [
        Some(json!(an_hour_ago.to_string())),
        Some(json!(an_hour_ago)),
        Some(json!("soon")),
        Some(json!(1.5)),
        None,
    ];
    for timestamp in timestamps {
        let state = whatsapp_state(&[]);
        let mut status = json!({ "id": "wamid.never-logged", "status": "delivered" });
        if let Some(ts) = &timestamp {
            status["timestamp"] = ts.clone();
        }
        let body = meta_status_event(json!([status]));

        let reply = post_whatsapp_event(&state, &body, signed(&body)).await?;

        assert_eq!(reply.status, StatusCode::OK, "{timestamp:?}");
        assert_eq!(reply.json()?, json!({ "ok": true, "updated": 0 }));
    }
    Ok(())
}

#[tokio::test]
async fn whatsapp_event_without_a_valid_signature_is_refused() -> TestResult {
    let state = whatsapp_state(&[("wamid.a", WhatsAppDeliveryStatus::Sent)]);
    let body = meta_status_event(json!([{ "id": "wamid.a", "status": "read" }]));
    let forged = Some(sign_oneuptime_webhook(
        "not-the-app-secret",
        body.as_bytes(),
    ));

    for signature in [None, forged, Some("sha256=zz".to_owned())] {
        let reply = post_whatsapp_event(&state, &body, signature).await?;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
        assert_eq!(reply.error()?, "invalid whatsapp signature");
    }
    assert_eq!(
        state.whatsapp_statuses.lock().get("wamid.a").copied(),
        Some(WhatsAppDeliveryStatus::Sent)
    );
    Ok(())
}

#[tokio::test]
async fn whatsapp_event_is_refused_while_no_app_secret_is_configured() -> TestResult {
    for configured in [None, Some("  ")] {
        let state = Arc::new(NotificationRouterState {
            whatsapp_app_secret: configured.map(str::to_owned),
            ..NotificationRouterState::default()
        });
        let body = meta_status_event(json!([{ "id": "wamid.a", "status": "read" }]));

        let reply = post_whatsapp_event(&state, &body, signed(&body)).await?;

        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{configured:?}");
        assert_eq!(reply.error()?, "whatsapp app secret not configured");
    }
    Ok(())
}

#[tokio::test]
async fn whatsapp_event_that_is_signed_but_not_json_is_400() -> TestResult {
    let state = whatsapp_state(&[]);

    let reply = post_whatsapp_event(&state, "entry=1", signed("entry=1")).await?;

    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(reply.error()?, "invalid json");
    Ok(())
}

// ----------------------------------------------------------------------------
// Expo push relay
// ----------------------------------------------------------------------------

fn relay_state(expo: &FakeProvider) -> NotificationRouterState {
    NotificationRouterState {
        expo_client: Some(Arc::new(ExpoPushClient::new(
            format!("{}/push/send", expo.base_url),
            format!("{}/push/getReceipts", expo.base_url),
            Some("expo-access-token".to_owned()),
        ))),
        ..NotificationRouterState::default()
    }
}

fn relay_send_body() -> Value {
    json!({
        "targets": [{
            "to": "ExponentPushToken[abc]",
            "title": "Incident",
            "body": "Checkout API is down",
            "level": "critical"
        }]
    })
}

#[tokio::test]
async fn push_relay_send_answers_expos_tickets() -> TestResult {
    let expo = FakeProvider::start(
        StatusCode::OK,
        r#"{"data":[{"status":"ok","id":"ticket-1"}]}"#,
    )
    .await?;
    let app = router(relay_state(&expo));

    let reply = post_json(&app, "/push-relay/send", &relay_send_body()).await?;

    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(
        reply.json()?,
        json!({
            "success": true,
            "tickets": [{ "status": "ok", "id": "ticket-1", "error_code": null, "message": null }]
        })
    );
    let request = expo.single_request()?;
    assert_eq!(request.path, "/push/send");
    assert_eq!(
        request.header("authorization"),
        Some("Bearer expo-access-token")
    );
    let messages = request.json()?;
    assert_eq!(messages[0]["to"], "ExponentPushToken[abc]");
    assert_eq!(messages[0]["interruptionLevel"], "critical");
    Ok(())
}

#[tokio::test]
async fn push_relay_send_answers_410_when_the_device_is_gone() -> TestResult {
    let expo = FakeProvider::start(
        StatusCode::GONE,
        r#"{"message":"ExponentPushToken[abc] is not a registered push notification recipient","details":{"error":"DeviceNotRegistered"}}"#,
    )
    .await?;
    let app = router(relay_state(&expo));

    let reply = post_json(&app, "/push-relay/send", &relay_send_body()).await?;

    // Node's answer word for word: a sender reads both the 410 and `details.error`.
    assert_eq!(reply.status, StatusCode::GONE);
    assert_eq!(
        reply.json()?,
        json!({
            "message": "Expo says this device is no longer registered for push notifications (DeviceNotRegistered): the mobile app was removed from it, or its push token is no longer valid.",
            "details": { "error": "DeviceNotRegistered" }
        })
    );
    Ok(())
}

#[tokio::test]
async fn push_relay_send_answers_422_with_expos_refusal() -> TestResult {
    let expo = FakeProvider::start(
        StatusCode::UNPROCESSABLE_ENTITY,
        r#"{"message":"Message too big for ExponentPushToken[abc]","details":{"error":"MessageTooBig"}}"#,
    )
    .await?;
    let app = router(relay_state(&expo));

    let reply = post_json(&app, "/push-relay/send", &relay_send_body()).await?;

    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    let answer = reply.json()?;
    assert_eq!(answer["details"], json!({ "error": "MessageTooBig" }));
    let message = answer["message"].as_str().ok_or("no message")?;
    assert!(message.starts_with("Message too big for "), "{message}");
    // The push token is taken out of what the relay passes on.
    assert!(!message.contains("ExponentPushToken[abc]"), "{message}");
    Ok(())
}

#[tokio::test]
async fn push_relay_send_passes_on_a_refusal_naming_no_code_as_it_is() -> TestResult {
    let expo = FakeProvider::start(StatusCode::UNPROCESSABLE_ENTITY, "push refused").await?;
    let app = router(relay_state(&expo));

    let reply = post_json(&app, "/push-relay/send", &relay_send_body()).await?;

    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        reply.json()?,
        json!({ "message": "push refused", "details": {} })
    );
    Ok(())
}
