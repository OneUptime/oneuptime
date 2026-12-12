//! The notification router's voice, SMS, Call & SMS Gateway and phone number
//! endpoints, with Twilio and the gateway faked on 127.0.0.1.

mod router_support;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::Utc;
use ou_notifications::router::NotificationRouterState;
use ou_notifications::voice_sms::{compute_twilio_signature, verify_keypad_token};
use router_support::{router, send, TestResult};
use serde_json::json;
use std::collections::BTreeMap;

const AUTH_TOKEN: &str = "twilio-auth-token";
const PUBLIC_BASE: &str = "https://oneuptime.example.com";

// ----------------------------------------------------------------------------
// Twilio status callbacks
// ----------------------------------------------------------------------------

fn callback_state() -> NotificationRouterState {
    NotificationRouterState {
        twilio_webhook_auth_token: Some(AUTH_TOKEN.to_owned()),
        twilio_callback_token: Some("cb-token".to_owned()),
        twilio_public_base_url: PUBLIC_BASE.to_owned(),
        ..NotificationRouterState::default()
    }
}

const DELIVERED_FORM: &str = "MessageSid=SM42&MessageStatus=delivered";

fn delivered_params() -> BTreeMap<String, Vec<String>> {
    BTreeMap::from([
        ("MessageSid".to_owned(), vec!["SM42".to_owned()]),
        ("MessageStatus".to_owned(), vec!["delivered".to_owned()]),
    ])
}

/// A Twilio callback to `path`, signed as Twilio signs it: at `signed_url`.
fn twilio_callback(
    path: &str,
    signed_url: &str,
    extra_headers: &[(&str, &str)],
) -> Result<Request<Body>, axum::http::Error> {
    let signature = compute_twilio_signature(AUTH_TOKEN, signed_url, &delivered_params());
    let mut request = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/x-www-form-urlencoded")
        .header("x-twilio-signature", signature);
    for (name, value) in extra_headers {
        request = request.header(*name, *value);
    }
    request.body(Body::from(DELIVERED_FORM))
}

#[tokio::test]
async fn status_callback_is_verified_at_the_public_url_twilio_called() -> TestResult {
    let app = router(callback_state());
    // Twilio was given /notification/...; the ingress serves it at /api/notification/....
    let cases = [
        (
            "/api/notification/sms/status-callback/cb-token",
            format!("{PUBLIC_BASE}/notification/sms/status-callback/cb-token"),
        ),
        (
            "/api/notification/call/status-callback/cb-token",
            format!("{PUBLIC_BASE}/notification/call/status-callback/cb-token"),
        ),
        (
            "/sms/status-callback/cb-token",
            format!("{PUBLIC_BASE}/sms/status-callback/cb-token"),
        ),
        (
            "/sms/status-callback/cb-token?attempt=2",
            format!("{PUBLIC_BASE}/sms/status-callback/cb-token?attempt=2"),
        ),
    ];
    for (path, signed_url) in cases {
        let reply = send(&app, twilio_callback(path, &signed_url, &[])?).await?;
        assert_eq!(reply.status, StatusCode::OK, "{path}");
        assert_eq!(reply.json()?, json!({ "ok": true }));
    }
    Ok(())
}

#[tokio::test]
async fn status_callback_signature_never_covers_a_path_the_request_did_not_call() -> TestResult {
    let app = router(callback_state());
    // Signed for another URL: a forwarded-URI header must not stand in for the path.
    let signed_elsewhere = format!("{PUBLIC_BASE}/notification/sms/status-callback/other");
    let reply = send(
        &app,
        twilio_callback(
            "/api/notification/sms/status-callback/cb-token",
            &signed_elsewhere,
            &[("x-forwarded-uri", "/notification/sms/status-callback/other")],
        )?,
    )
    .await?;

    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert_eq!(reply.error()?, "invalid twilio signature");
    Ok(())
}

#[tokio::test]
async fn status_callback_is_verified_at_the_scheme_and_host_the_request_names() -> TestResult {
    let app = router(callback_state());
    let path = "/api/notification/sms/status-callback/cb-token";

    let forwarded = send(
        &app,
        twilio_callback(
            path,
            "https://status.example.org/notification/sms/status-callback/cb-token",
            &[
                ("x-forwarded-proto", "https, http"),
                ("x-forwarded-host", "status.example.org, ingress.internal"),
            ],
        )?,
    )
    .await?;
    assert_eq!(forwarded.status, StatusCode::OK);

    let direct = send(
        &app,
        twilio_callback(
            path,
            "http://10.0.0.7:3000/notification/sms/status-callback/cb-token",
            &[("host", "10.0.0.7:3000")],
        )?,
    )
    .await?;
    assert_eq!(direct.status, StatusCode::OK);

    // The usual case: the ingress names the configured public host itself.
    let via_ingress = send(
        &app,
        twilio_callback(
            path,
            &format!("{PUBLIC_BASE}/notification/sms/status-callback/cb-token"),
            &[
                ("x-forwarded-proto", "https"),
                ("x-forwarded-host", "oneuptime.example.com"),
            ],
        )?,
    )
    .await?;
    assert_eq!(via_ingress.status, StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn status_callback_refuses_a_wrong_token_or_a_bad_signature_with_403() -> TestResult {
    let app = router(callback_state());

    let wrong_token = send(
        &app,
        twilio_callback(
            "/sms/status-callback/guessed",
            &format!("{PUBLIC_BASE}/sms/status-callback/guessed"),
            &[],
        )?,
    )
    .await?;
    assert_eq!(wrong_token.status, StatusCode::FORBIDDEN);

    let unsigned = Request::builder()
        .method("POST")
        .uri("/sms/status-callback/cb-token")
        .body(Body::from(DELIVERED_FORM))?;
    let reply = send(&app, unsigned).await?;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert_eq!(reply.error()?, "invalid twilio signature");
    Ok(())
}

#[tokio::test]
async fn status_callback_is_refused_while_its_secrets_are_not_configured() -> TestResult {
    let signed_url = format!("{PUBLIC_BASE}/sms/status-callback/cb-token");
    let without_token = router(NotificationRouterState {
        twilio_callback_token: None,
        ..callback_state()
    });
    let reply = send(
        &without_token,
        twilio_callback("/sms/status-callback/cb-token", &signed_url, &[])?,
    )
    .await?;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert_eq!(reply.error()?, "callback token not configured");

    let without_auth_token = router(NotificationRouterState {
        twilio_webhook_auth_token: None,
        ..callback_state()
    });
    let reply = send(
        &without_auth_token,
        twilio_callback("/sms/status-callback/cb-token", &signed_url, &[])?,
    )
    .await?;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert_eq!(reply.error()?, "twilio auth token not configured");
    Ok(())
}

// ----------------------------------------------------------------------------
// Incoming calls
// ----------------------------------------------------------------------------

fn incoming_call(signed_url: &str) -> Result<Request<Body>, axum::http::Error> {
    let params = BTreeMap::from([
        ("CallSid".to_owned(), vec!["CA9".to_owned()]),
        ("To".to_owned(), vec!["+15550001111".to_owned()]),
    ]);
    let signature = compute_twilio_signature(AUTH_TOKEN, signed_url, &params);
    Request::builder()
        .method("POST")
        .uri("/api/notification/incoming-call/webhook")
        .header("content-type", "application/x-www-form-urlencoded")
        .header("x-twilio-signature", signature)
        .body(Body::from("CallSid=CA9&To=%2B15550001111"))
}

#[tokio::test]
async fn incoming_call_signed_by_twilio_is_answered_with_a_keypad_prompt() -> TestResult {
    let app = router(callback_state());

    let reply = send(
        &app,
        incoming_call(&format!("{PUBLIC_BASE}/notification/incoming-call/webhook"))?,
    )
    .await?;

    assert_eq!(reply.status, StatusCode::OK);
    let xml = reply.text();
    assert!(xml.contains("<Gather"));
    assert!(xml.contains("Press 1 to acknowledge."));
    let token = xml
        .split("/call/gather-input?token=")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .ok_or("the prompt carries no keypad token")?;
    assert!(verify_keypad_token(
        "test-keypad-secret",
        "incoming-call",
        "ack",
        token,
        Utc::now().timestamp()
    ));
    Ok(())
}

#[tokio::test]
async fn incoming_call_not_signed_for_its_url_is_refused() -> TestResult {
    let app = router(callback_state());

    let reply = send(
        &app,
        incoming_call(&format!("{PUBLIC_BASE}/notification/other/webhook"))?,
    )
    .await?;

    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert_eq!(reply.error()?, "invalid twilio signature");
    Ok(())
}

#[tokio::test]
async fn incoming_call_is_refused_while_no_auth_token_is_configured() -> TestResult {
    let app = router(NotificationRouterState {
        twilio_webhook_auth_token: None,
        ..callback_state()
    });
    let unsigned = Request::builder()
        .method("POST")
        .uri("/incoming-call/webhook")
        .body(Body::from("CallSid=CA9"))?;

    let reply = send(&app, unsigned).await?;

    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert_eq!(reply.error()?, "twilio auth token not configured");
    Ok(())
}
