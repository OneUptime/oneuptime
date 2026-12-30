//! The addresses of the notification router that all messages and calls once shared, and the test of
//! the Call & SMS Gateway, with the gateway faked on 127.0.0.1.
use crate::router_support::{post_json, router, send, FakeProvider, TestResult};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use ou_http_kit::sign_oneuptime_webhook;
use ou_notifications::router::NotificationRouterState;
use ou_notifications::voice_sms::CallAndSmsGatewayClient;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

/// Twilio is given an address of its own for each message and for each call it places or puts
/// through, and the keys of a page go to the page's own. Nothing is taken at an address without
/// them, as at any that is not there.
#[tokio::test]
async fn nothing_is_taken_at_an_address_that_names_no_message() -> TestResult {
    let app = router(NotificationRouterState::default());
    for prefix in ["", "/api/notification"] {
        for path in [
            "/no-such-address",
            "/call/gather-input/7f7c8a52-6a0e-4d6f-9c51-0a2f6d3b9e11?token=signed",
            "/call/gather-input?itemId=7f7c8a52-6a0e-4d6f-9c51-0a2f6d3b9e11&token=signed",
            "/sms/status-callback/token",
            "/call/status-callback/token",
            "/incoming-call/webhook",
            "/incoming-call/dial-status?callLogId=1&callLogItemId=2",
        ] {
            let posted = Request::post(format!("{prefix}{path}"))
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("AccountSid=AC1&Digits=1"))?;
            let reply = send(&app, posted).await?;
            assert_eq!(reply.status, StatusCode::NOT_FOUND, "{prefix}{path}");
            assert_eq!(reply.text(), "", "{prefix}{path}");
        }
    }
    Ok(())
}

const GATEWAY_SECRET: &str = "gateway-signing-secret";

fn gateway_state(url: &str) -> NotificationRouterState {
    let mut client = CallAndSmsGatewayClient::new(url, GATEWAY_SECRET);
    client.retry_delays = [Duration::from_millis(1), Duration::from_millis(1)];
    NotificationRouterState {
        gateway_client: Some(Arc::new(client)),
        ..NotificationRouterState::default()
    }
}

#[tokio::test]
async fn a_test_of_the_gateway_says_whether_it_takes_messages() -> TestResult {
    for (answers, says) in [
        (
            StatusCode::NO_CONTENT,
            json!({
                "ok": true, "statusCode": 204,
                "message": "Sent to the SMS and call gateway (HTTP 204).",
            }),
        ),
        (
            StatusCode::BAD_REQUEST,
            json!({
                "ok": false, "statusCode": 400,
                "message": "Not delivered: the SMS and call gateway answered HTTP 400.",
            }),
        ),
    ] {
        let gateway = FakeProvider::start(answers, "").await?;
        let app = router(gateway_state(&format!("{}/hook", gateway.base_url)));

        let reply = post_json(&app, "/call-and-sms-gateway/test", &json!({})).await?;

        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.json()?, says);
        let request = gateway.single_request()?;
        assert_eq!(request.path, "/hook");
        assert_eq!(request.header("x-oneuptime-event"), Some("test"));
        let signature = sign_oneuptime_webhook(GATEWAY_SECRET, &request.body);
        assert_eq!(
            request.header("x-oneuptime-signature"),
            Some(signature.as_str())
        );
        assert_eq!(request.json()?["event"], "test");
    }

    let nowhere = router(NotificationRouterState::default());
    let reply = post_json(&nowhere, "/call-and-sms-gateway/test", &json!({})).await?;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(reply.error()?, "Call and SMS gateway is not configured.");
    Ok(())
}
