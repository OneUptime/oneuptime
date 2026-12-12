//! The notification router's voice, SMS, Call & SMS Gateway and phone number
//! endpoints, with Twilio and the gateway faked on 127.0.0.1.

mod router_support;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::Utc;
use ou_http_kit::sign_oneuptime_webhook;
use ou_notifications::router::NotificationRouterState;
use ou_notifications::voice_sms::{
    compute_twilio_signature, sign_keypad_token, verify_keypad_token, CallAndSmsGatewayClient,
    TwilioClient,
};
use router_support::{post_json, router, send, FakeProvider, Reply, TestResult};
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

// concat! keeps GitHub's secret scanning from reading this test value as a real account SID.
const ACCOUNT_SID: &str = concat!("AC", "0123456789abcdef0123456789abcdef");
const AUTH_TOKEN: &str = "twilio-auth-token";
const PUBLIC_BASE: &str = "https://oneuptime.example.com";

fn state_with_twilio(base_url: &str) -> NotificationRouterState {
    NotificationRouterState {
        twilio_client: Some(Arc::new(TwilioClient::new(
            ACCOUNT_SID,
            AUTH_TOKEN,
            "+15550001111",
            Some(base_url.to_owned()),
        ))),
        ..NotificationRouterState::default()
    }
}

async fn twilio_answering(status: StatusCode, body: &str) -> Result<FakeProvider, std::io::Error> {
    FakeProvider::start(status, body).await
}

// ----------------------------------------------------------------------------
// SMS and calls
// ----------------------------------------------------------------------------

#[tokio::test]
async fn sms_send_posts_the_message_to_twilio_and_answers_its_sid() -> TestResult {
    let twilio = twilio_answering(StatusCode::CREATED, r#"{"sid":"SM42"}"#).await?;
    let app = router(state_with_twilio(&twilio.base_url));

    let reply = post_json(
        &app,
        "/sms/send",
        &json!({
            "to": "+15557654321",
            "body": "Checkout API is down",
            "status_callback_url": "https://oneuptime.example.com/notification/sms/status-callback/t1"
        }),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.json()?, json!({ "sid": "SM42" }));
    let request = twilio.single_request()?;
    assert_eq!(request.method, "POST");
    assert_eq!(
        request.path,
        format!("/2010-04-01/Accounts/{ACCOUNT_SID}/Messages.json")
    );
    let basic = format!(
        "Basic {}",
        STANDARD.encode(format!("{ACCOUNT_SID}:{AUTH_TOKEN}"))
    );
    assert_eq!(request.header("authorization"), Some(basic.as_str()));
    assert_eq!(request.form_value("To").as_deref(), Some("+15557654321"));
    assert_eq!(request.form_value("From").as_deref(), Some("+15550001111"));
    assert_eq!(
        request.form_value("Body").as_deref(),
        Some("Checkout API is down")
    );
    assert_eq!(
        request.form_value("StatusCallback").as_deref(),
        Some("https://oneuptime.example.com/notification/sms/status-callback/t1#rc=3&rp=ct,5xx")
    );
    Ok(())
}

#[tokio::test]
async fn sms_send_answers_502_with_twilios_refusal() -> TestResult {
    let twilio = twilio_answering(
        StatusCode::BAD_REQUEST,
        r#"{"code":21211,"message":"The 'To' number is not a valid phone number."}"#,
    )
    .await?;
    let app = router(state_with_twilio(&twilio.base_url));

    let reply = post_json(&app, "/sms/send", &json!({ "to": "+1", "body": "hi" })).await?;

    assert_eq!(reply.status, StatusCode::BAD_GATEWAY);
    let error = reply.error()?;
    assert!(error.starts_with("Twilio returned HTTP 400"), "{error}");
    assert!(error.contains("21211"));
    Ok(())
}

#[tokio::test]
async fn twilio_endpoints_answer_503_without_a_twilio_client() -> TestResult {
    let app = router(NotificationRouterState::default());
    let requests = [
        ("/sms/send", json!({ "to": "+1555", "body": "hi" })),
        (
            "/call/make-call",
            json!({ "to": "+1555", "steps": [{ "type": "hangup" }] }),
        ),
        ("/phone-number/search", json!({ "country_code": "US" })),
        ("/phone-number/purchase", json!({ "phone_number": "+1555" })),
        (
            "/phone-number/release",
            json!({ "incoming_number_sid": "PN1" }),
        ),
    ];
    for (path, body) in requests {
        let reply = post_json(&app, path, &body).await?;
        assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE, "{path}");
        assert_eq!(reply.error()?, "twilio client not configured", "{path}");
    }
    Ok(())
}

#[tokio::test]
async fn make_call_places_the_call_with_answering_machine_detection_by_default() -> TestResult {
    let twilio = twilio_answering(StatusCode::CREATED, r#"{"sid":"CA7"}"#).await?;
    let app = router(state_with_twilio(&twilio.base_url));

    let reply = post_json(
        &app,
        "/call/make-call",
        &json!({
            "to": "+15557654321",
            "steps": [{ "type": "say", "message": "Checkout API is down" }, { "type": "hangup" }],
            "status_callback_url": "https://oneuptime.example.com/notification/call/status-callback/t2"
        }),
    )
    .await?;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.json()?, json!({ "sid": "CA7" }));

    let without_amd = post_json(
        &app,
        "/call/make-call",
        &json!({ "to": "+15557654321", "steps": [{ "type": "hangup" }], "enable_amd": false }),
    )
    .await?;
    assert_eq!(without_amd.status, StatusCode::OK);

    let requests = twilio.requests();
    let [with_amd_request, without_amd_request] = requests.as_slice() else {
        return Err("expected two calls placed".into());
    };
    assert_eq!(
        with_amd_request.path,
        format!("/2010-04-01/Accounts/{ACCOUNT_SID}/Calls.json")
    );
    let twiml = with_amd_request
        .form_value("Twiml")
        .ok_or("no Twiml posted")?;
    assert!(twiml.contains("Checkout API is down"));
    assert!(twiml.contains("<Hangup/>"));
    assert_eq!(
        with_amd_request.form_value("MachineDetection").as_deref(),
        Some("DetectMessageEnd")
    );
    assert_eq!(
        with_amd_request.form_value("StatusCallback").as_deref(),
        Some("https://oneuptime.example.com/notification/call/status-callback/t2#rc=3&rp=ct,5xx")
    );
    assert_eq!(without_amd_request.form_value("MachineDetection"), None);
    Ok(())
}

#[tokio::test]
async fn make_call_answers_502_when_twilio_refuses_the_call() -> TestResult {
    let twilio = twilio_answering(
        StatusCode::UNAUTHORIZED,
        r#"{"code":20003,"message":"Authenticate"}"#,
    )
    .await?;
    let app = router(state_with_twilio(&twilio.base_url));

    let reply = post_json(
        &app,
        "/call/make-call",
        &json!({ "to": "+15557654321", "steps": [{ "type": "hangup" }] }),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::BAD_GATEWAY);
    assert!(reply.error()?.starts_with("Twilio returned HTTP 401"));
    Ok(())
}

#[tokio::test]
async fn twiml_endpoint_renders_the_steps_as_xml() -> TestResult {
    let app = router(NotificationRouterState::default());

    let reply = post_json(
        &app,
        "/call/twiml",
        &json!({ "steps": [{ "type": "say", "message": "Database <primary> is down" }, { "type": "hangup" }] }),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(
        reply.header("content-type"),
        Some("application/xml; charset=utf-8")
    );
    let xml = reply.text();
    assert!(xml.contains("<Response>"));
    assert!(xml.contains("Database &lt;primary&gt; is down"));
    assert!(xml.contains("<Hangup/>"));
    Ok(())
}

// ----------------------------------------------------------------------------
// Keypad input
// ----------------------------------------------------------------------------

async fn gather(digits: Option<&str>, token: &str) -> Result<Reply, Box<dyn std::error::Error>> {
    let app = router(NotificationRouterState::default());
    post_json(
        &app,
        "/call/gather-input",
        &json!({ "token": token, "timeline_id": "timeline-1", "action": "ack", "digits": digits }),
    )
    .await
}

fn keypad_token(timeline_id: &str, expires_at: i64) -> String {
    // The secret `NotificationRouterState::default()` signs keypad tokens with.
    sign_keypad_token("test-keypad-secret", timeline_id, "ack", expires_at)
}

#[tokio::test]
async fn gather_input_answers_each_key_with_its_spoken_reply() -> TestResult {
    let token = keypad_token("timeline-1", Utc::now().timestamp() + 300);
    let cases = [
        (Some("1"), "Incident acknowledged. Thank you."),
        (Some("2"), "Escalating to next responder."),
        (Some("9"), "Input recorded."),
        (None, "Input recorded."),
    ];
    for (digits, spoken) in cases {
        let reply = gather(digits, &token).await?;
        assert_eq!(reply.status, StatusCode::OK, "digits {digits:?}");
        assert_eq!(
            reply.header("content-type"),
            Some("application/xml; charset=utf-8")
        );
        let xml = reply.text();
        assert!(xml.contains(spoken), "digits {digits:?}: {xml}");
        assert!(xml.contains("<Hangup/>"));
    }
    Ok(())
}

#[tokio::test]
async fn gather_input_refuses_a_token_of_another_timeline_or_an_expired_one() -> TestResult {
    let other_timeline = keypad_token("timeline-2", Utc::now().timestamp() + 300);
    let expired = keypad_token("timeline-1", Utc::now().timestamp() - 3600);
    for token in [other_timeline, expired, "not-a-token".to_owned()] {
        let reply = gather(Some("1"), &token).await?;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
        assert_eq!(reply.error()?, "invalid or expired keypad token");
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

// ----------------------------------------------------------------------------
// Call & SMS Gateway
// ----------------------------------------------------------------------------

const GATEWAY_SECRET: &str = "gateway-signing-secret";

fn gateway_state(url: &str) -> NotificationRouterState {
    let mut client = CallAndSmsGatewayClient::new(url, GATEWAY_SECRET);
    client.retry_delays = [Duration::from_millis(1), Duration::from_millis(1)];
    NotificationRouterState {
        gateway_client: Some(Arc::new(client)),
        gateway_callback_token: Some("gw-token".to_owned()),
        ..NotificationRouterState::default()
    }
}

#[tokio::test]
async fn gateway_send_posts_a_signed_payload_and_reports_delivery() -> TestResult {
    let gateway = FakeProvider::start(StatusCode::OK, "{}").await?;
    let app = router(gateway_state(&format!("{}/hook", gateway.base_url)));

    let reply = post_json(
        &app,
        "/call-and-sms-gateway/send",
        &json!({
            "event": "sms",
            "id": "msg-1",
            "to": "+15557654321",
            "message": "Your code is 123456",
            "is_sensitive": true,
            "project": ["project-1", "Acme"]
        }),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::OK);
    let outcome = reply.json()?;
    assert_eq!(outcome["delivered"], true);
    assert_eq!(outcome["status_code"], 200);
    assert_eq!(outcome["attempts"], 1);
    let request = gateway.single_request()?;
    assert_eq!(request.path, "/hook");
    assert_eq!(request.header("x-oneuptime-event"), Some("sms"));
    let expected_signature = sign_oneuptime_webhook(GATEWAY_SECRET, &request.body);
    assert_eq!(
        request.header("x-oneuptime-signature"),
        Some(expected_signature.as_str())
    );
    let payload = request.json()?;
    assert_eq!(payload["event"], "sms");
    assert_eq!(payload["id"], "msg-1");
    assert_eq!(payload["to"], "+15557654321");
    assert_eq!(payload["message"], "Your code is 123456");
    assert_eq!(payload["isSensitive"], true);
    assert_eq!(
        payload["project"],
        json!({ "id": "project-1", "name": "Acme" })
    );
    Ok(())
}

#[tokio::test]
async fn gateway_send_answers_502_when_the_gateway_refuses() -> TestResult {
    let gateway = FakeProvider::start(StatusCode::BAD_REQUEST, r#"{"error":"bad number"}"#).await?;
    let app = router(gateway_state(&gateway.base_url));

    let reply = post_json(
        &app,
        "/call-and-sms-gateway/send",
        &json!({ "event": "call", "id": "msg-2", "to": "+1", "message": "Down" }),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::BAD_GATEWAY);
    let outcome = reply.json()?;
    assert_eq!(outcome["delivered"], false);
    assert_eq!(outcome["status_code"], 400);
    // A 4xx is final: the gateway is not asked again.
    assert_eq!(outcome["attempts"], 1);
    assert_eq!(gateway.requests().len(), 1);
    Ok(())
}

#[tokio::test]
async fn gateway_test_always_sends_a_test_event() -> TestResult {
    let gateway = FakeProvider::start(StatusCode::NO_CONTENT, "").await?;
    let app = router(gateway_state(&gateway.base_url));

    let reply = post_json(
        &app,
        "/call-and-sms-gateway/test",
        &json!({ "event": "sms", "id": "test-1", "message": "Test from OneUptime" }),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::OK);
    let request = gateway.single_request()?;
    assert_eq!(request.header("x-oneuptime-event"), Some("test"));
    assert_eq!(request.json()?["event"], "test");
    Ok(())
}

#[tokio::test]
async fn gateway_endpoints_answer_503_without_a_gateway() -> TestResult {
    let app = router(NotificationRouterState::default());
    for path in ["/call-and-sms-gateway/send", "/call-and-sms-gateway/test"] {
        let reply = post_json(
            &app,
            path,
            &json!({ "event": "sms", "id": "m", "to": "+1", "message": "hi" }),
        )
        .await?;
        assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE, "{path}");
        assert_eq!(reply.error()?, "call and sms gateway not configured");
    }
    Ok(())
}

fn gateway_callback(token: &str, signature: &str) -> Result<Request<Body>, axum::http::Error> {
    Request::builder()
        .method("POST")
        .uri(format!("/call-and-sms-gateway/status-callback/{token}"))
        .header("x-oneuptime-signature", signature)
        .body(Body::from(r#"{"status":"delivered"}"#))
}

#[tokio::test]
async fn gateway_status_callback_needs_the_url_token_and_the_signature() -> TestResult {
    let app = router(gateway_state("http://127.0.0.1:9/unused"));
    let good_signature = sign_oneuptime_webhook(GATEWAY_SECRET, br#"{"status":"delivered"}"#);
    let other_signature = sign_oneuptime_webhook("other-secret", br#"{"status":"delivered"}"#);

    let accepted = send(&app, gateway_callback("gw-token", &good_signature)?).await?;
    assert_eq!(accepted.status, StatusCode::OK);
    assert_eq!(accepted.json()?, json!({ "ok": true }));

    for (token, signature) in [
        ("guessed", good_signature.as_str()),
        ("gw-token", other_signature.as_str()),
    ] {
        let refused = send(&app, gateway_callback(token, signature)?).await?;
        assert_eq!(refused.status, StatusCode::FORBIDDEN);
        assert_eq!(refused.error()?, "invalid gateway callback");
    }
    Ok(())
}

#[tokio::test]
async fn gateway_status_callback_is_refused_while_not_configured() -> TestResult {
    let signature = sign_oneuptime_webhook(GATEWAY_SECRET, br#"{"status":"delivered"}"#);

    let without_token = router(NotificationRouterState {
        gateway_callback_token: None,
        ..gateway_state("http://127.0.0.1:9/unused")
    });
    let reply = send(&without_token, gateway_callback("gw-token", &signature)?).await?;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert_eq!(reply.error()?, "gateway callback token not configured");

    let without_gateway = router(NotificationRouterState {
        gateway_callback_token: Some("gw-token".to_owned()),
        ..NotificationRouterState::default()
    });
    let reply = send(&without_gateway, gateway_callback("gw-token", &signature)?).await?;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert_eq!(reply.error()?, "call and sms gateway not configured");
    Ok(())
}

// ----------------------------------------------------------------------------
// Phone numbers
// ----------------------------------------------------------------------------

#[tokio::test]
async fn phone_number_search_lists_the_numbers_twilio_offers() -> TestResult {
    let twilio = twilio_answering(
        StatusCode::OK,
        r#"{"available_phone_numbers":[{"phone_number":"+15551230000","friendly_name":"(555) 123-0000","iso_country":"US"}]}"#,
    )
    .await?;
    let app = router(state_with_twilio(&twilio.base_url));

    let reply = post_json(
        &app,
        "/phone-number/search",
        &json!({ "country_code": "us", "area_code": "555" }),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(
        reply.json()?,
        json!([{ "phone_number": "+15551230000", "friendly_name": "(555) 123-0000", "iso_country": "US" }])
    );
    let request = twilio.single_request()?;
    assert_eq!(request.method, "GET");
    assert_eq!(
        request.path,
        format!("/2010-04-01/Accounts/{ACCOUNT_SID}/AvailablePhoneNumbers/US/Local.json")
    );
    assert_eq!(request.query.as_deref(), Some("AreaCode=555"));
    Ok(())
}

#[tokio::test]
async fn phone_number_purchase_buys_the_number_with_its_voice_url() -> TestResult {
    let twilio = twilio_answering(
        StatusCode::CREATED,
        r#"{"sid":"PN77","phone_number":"+15551230000"}"#,
    )
    .await?;
    let app = router(state_with_twilio(&twilio.base_url));

    let reply = post_json(
        &app,
        "/phone-number/purchase",
        &json!({ "phone_number": "+15551230000", "voice_url": "https://oneuptime.example.com/notification/incoming-call/webhook" }),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(
        reply.json()?,
        json!({ "sid": "PN77", "phone_number": "+15551230000" })
    );
    let request = twilio.single_request()?;
    assert_eq!(
        request.path,
        format!("/2010-04-01/Accounts/{ACCOUNT_SID}/IncomingPhoneNumbers.json")
    );
    assert_eq!(
        request.form_value("PhoneNumber").as_deref(),
        Some("+15551230000")
    );
    assert_eq!(
        request.form_value("VoiceUrl").as_deref(),
        Some("https://oneuptime.example.com/notification/incoming-call/webhook")
    );
    Ok(())
}

#[tokio::test]
async fn phone_number_release_deletes_the_number_at_twilio() -> TestResult {
    let twilio = twilio_answering(StatusCode::NO_CONTENT, "").await?;
    let app = router(state_with_twilio(&twilio.base_url));

    let reply = post_json(
        &app,
        "/phone-number/release",
        &json!({ "incoming_number_sid": "PN77" }),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.json()?, json!({ "released": true }));
    let request = twilio.single_request()?;
    assert_eq!(request.method, "DELETE");
    assert_eq!(
        request.path,
        format!("/2010-04-01/Accounts/{ACCOUNT_SID}/IncomingPhoneNumbers/PN77.json")
    );
    Ok(())
}

#[tokio::test]
async fn phone_number_endpoints_answer_502_when_twilio_refuses() -> TestResult {
    let twilio = twilio_answering(
        StatusCode::FORBIDDEN,
        r#"{"code":20008,"message":"Resource not accessible with Test Account Credentials"}"#,
    )
    .await?;
    let app = router(state_with_twilio(&twilio.base_url));
    let requests = [
        ("/phone-number/search", json!({ "country_code": "US" })),
        (
            "/phone-number/purchase",
            json!({ "phone_number": "+15551230000" }),
        ),
        (
            "/phone-number/release",
            json!({ "incoming_number_sid": "PN77" }),
        ),
    ];
    for (path, body) in requests {
        let reply = post_json(&app, path, &body).await?;
        assert_eq!(reply.status, StatusCode::BAD_GATEWAY, "{path}");
        let error = reply.error()?;
        assert!(
            error.starts_with("Twilio returned HTTP 403"),
            "{path}: {error}"
        );
        assert!(error.contains("20008"), "{path}: {error}");
    }
    Ok(())
}
