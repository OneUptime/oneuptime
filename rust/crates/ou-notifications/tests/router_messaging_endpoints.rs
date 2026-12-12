//! The notification router's Telegram, WhatsApp, outgoing webhook, Expo push
//! relay and server test endpoints, with the providers faked on 127.0.0.1.

mod router_support;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use ou_notifications::router::NotificationRouterState;
use router_support::{router, send, Reply, TestResult};
use serde_json::json;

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
