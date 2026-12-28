//! The notification router's callbacks of Twilio, its incoming calls and the test of the Call & SMS
//! Gateway, with the gateway faked on 127.0.0.1.
use crate::router_support::{post_json, router, send, FakeProvider, Reply, TestResult};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::Utc;
use ou_http_kit::sign_oneuptime_webhook;
use ou_notifications::router::{sign_on_call_keypad_token, NotificationRouterState};
use ou_notifications::voice_sms::{compute_twilio_signature, CallAndSmsGatewayClient};
use serde_json::{json, Map};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

const AUTH_TOKEN: &str = "twilio-auth-token";
const PUBLIC_BASE: &str = "https://oneuptime.example.com";

// ----------------------------------------------------------------------------
// Keypad input
// ----------------------------------------------------------------------------

/// The secret the tests' states sign keypad tokens with.
const KEYPAD_SECRET: &str = "test-keypad-secret";

fn keypad_answers() -> Map<String, serde_json::Value> {
    let mut map = Map::new();
    map.insert(
        "1".to_owned(),
        json!({ "sayMessage": "Incident acknowledged. Thank you." }),
    );
    map.insert(
        "2".to_owned(),
        json!({ "sayMessage": "Escalating to next responder." }),
    );
    map.insert(
        "default".to_owned(),
        json!({ "sayMessage": "Input recorded." }),
    );
    map
}

fn hs256_keypad_token(
    item_id: &str,
    now: chrono::DateTime<Utc>,
) -> Result<String, Box<dyn std::error::Error>> {
    sign_on_call_keypad_token(KEYPAD_SECRET, item_id, &keypad_answers(), None, None, now)
        .ok_or_else(|| "failed to sign HS256 keypad token".into())
}

async fn gather_signed(
    item_id: &str,
    digits: Option<&str>,
    token: &str,
) -> Result<Reply, Box<dyn std::error::Error>> {
    let app = router(callback_state());
    let path = format!("/call/gather-input/{item_id}?token={token}");
    let signed_url = format!("{PUBLIC_BASE}{path}");
    let mut params = BTreeMap::new();
    let form = if let Some(d) = digits {
        params.insert("Digits".to_owned(), vec![d.to_owned()]);
        format!("Digits={d}")
    } else {
        String::new()
    };
    let sig = compute_twilio_signature(AUTH_TOKEN, &signed_url, &params);
    let req = Request::builder()
        .method("POST")
        .uri(&path)
        .header("content-type", "application/x-www-form-urlencoded")
        .header("x-twilio-signature", sig)
        .body(Body::from(form))?;
    send(&app, req).await
}

#[tokio::test]
async fn gather_input_answers_each_key_with_its_spoken_reply() -> TestResult {
    let cases = [
        (Some("1"), "Incident acknowledged. Thank you."),
        (Some("2"), "Escalating to next responder."),
        (Some("9"), "Input recorded."),
        (None, "Input recorded."),
    ];
    for (digits, spoken) in cases {
        let token = hs256_keypad_token("timeline-1", Utc::now())?;
        let reply = gather_signed("timeline-1", digits, &token).await?;
        assert_eq!(reply.status, StatusCode::OK, "digits {digits:?}");
        assert_eq!(
            reply.header("content-type"),
            Some("text/xml; charset=utf-8")
        );
        let xml = reply.text();
        assert!(xml.contains(spoken), "digits {digits:?}: {xml}");
    }
    Ok(())
}

#[tokio::test]
async fn gather_input_refuses_a_token_of_another_timeline_or_an_expired_one() -> TestResult {
    let other_timeline = hs256_keypad_token("timeline-2", Utc::now())?;
    let expired = hs256_keypad_token("timeline-1", Utc::now() - chrono::Duration::hours(25))?;
    for token in [other_timeline, expired, "not-a-token".to_owned()] {
        let reply = gather_signed("timeline-1", Some("1"), &token).await?;
        assert_eq!(reply.status, StatusCode::FORBIDDEN);
        assert_eq!(reply.text(), "Forbidden");
    }
    Ok(())
}

// ----------------------------------------------------------------------------
// Twilio status callbacks
// ----------------------------------------------------------------------------

fn callback_state() -> NotificationRouterState {
    NotificationRouterState {
        twilio_webhook_auth_token: Some(AUTH_TOKEN.to_owned()),
        twilio_callback_token: Some("cb-token".to_owned()),
        twilio_public_base_url: PUBLIC_BASE.to_owned(),
        keypad_signing_secret: KEYPAD_SECRET.to_owned(),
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
async fn incoming_call_signed_by_twilio_is_answered_with_hangup_when_no_policy_store() -> TestResult
{
    let app = router(callback_state());

    let reply = send(
        &app,
        incoming_call(&format!("{PUBLIC_BASE}/notification/incoming-call/webhook"))?,
    )
    .await?;

    assert_eq!(reply.status, StatusCode::OK);
    let xml = reply.text();
    assert!(xml.contains("<Hangup/>"), "{xml}");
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

// ----------------------------------------------------------------------------
// Call & SMS Gateway
// ----------------------------------------------------------------------------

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
