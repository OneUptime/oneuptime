//! The notification router's voice, SMS, Call & SMS Gateway and phone number
//! endpoints, with Twilio and the gateway faked on 127.0.0.1.
use crate::router_support::{
    assert_unexplained, post_json, post_json_with_headers, router, send, FakeProvider,
    InMemoryPhoneNumberDataStore, Reply, TestAuthFixture, TestResult,
};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::Utc;
use ou_http_kit::sign_oneuptime_webhook;
use ou_notifications::router::PolicyPhoneNumberRow;
use ou_notifications::router::{sign_on_call_keypad_token, NotificationRouterState};
use ou_notifications::voice_sms::{
    compute_twilio_signature, CallAndSmsGatewayClient, TwilioClient,
};
use serde_json::{json, Map};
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
    assert_eq!(reply.json()?, json!({}));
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
async fn sms_send_answers_500_with_twilios_refusal() -> TestResult {
    let twilio = twilio_answering(
        StatusCode::BAD_REQUEST,
        r#"{"code":21211,"message":"The 'To' number is not a valid phone number."}"#,
    )
    .await?;
    let app = router(state_with_twilio(&twilio.base_url));

    let reply = post_json(&app, "/sms/send", &json!({ "to": "+1", "body": "hi" })).await?;

    assert_unexplained(&reply)?;
    Ok(())
}

#[tokio::test]
async fn twilio_endpoints_answer_400_without_a_twilio_client() -> TestResult {
    let auth = TestAuthFixture::build()?;
    let app = router(
        NotificationRouterState::default().with_auth_resolver(Arc::clone(&auth.resolver) as _),
    );
    let bearer = format!("Bearer {}", auth.owner_token);
    let internal_requests = [
        ("/sms/send", json!({ "to": "+1555", "message": "hi" })),
        (
            "/call/make-call",
            json!({ "to": "+1555", "steps": [{ "type": "hangup" }] }),
        ),
    ];
    for (path, body) in internal_requests {
        let reply = post_json(&app, path, &body).await?;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{path}");
        assert!(
            reply.error()?.contains("Twilio is not configured"),
            "{path}"
        );
    }
    let user_requests = [
        ("/phone-number/search", json!({ "countryCode": "US" })),
        ("/phone-number/purchase", json!({ "phoneNumber": "+1555" })),
        ("/phone-number/release", json!({ "phoneNumberId": "PN1" })),
    ];
    for (path, body) in user_requests {
        let reply = post_json_with_headers(
            &app,
            path,
            &[("authorization", &bearer), ("tenantid", &auth.project_id)],
            &body,
        )
        .await?;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{path}");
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
            "status_callback_url": "https://oneuptime.example.com/notification/call/status-callback/t2",
            "voicemail_callback_url": "https://oneuptime.example.com/notification/call/amd-callback/l2/t2"
        }),
    )
    .await?;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.json()?, json!({}));

    let without_amd = post_json(
        &app,
        "/call/make-call",
        &json!({ "to": "+15557654321", "steps": [{ "type": "hangup" }] }),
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
async fn make_call_answers_500_when_twilio_refuses_the_call() -> TestResult {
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

    assert_unexplained(&reply)?;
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
async fn gateway_send_answers_500_when_the_gateway_refuses() -> TestResult {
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
async fn gateway_endpoints_answer_400_without_a_gateway() -> TestResult {
    let app = router(NotificationRouterState::default());
    for path in ["/call-and-sms-gateway/send", "/call-and-sms-gateway/test"] {
        let reply = post_json(
            &app,
            path,
            &json!({ "event": "sms", "id": "m", "to": "+1", "message": "hi" }),
        )
        .await?;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(reply.error()?, "Call and SMS gateway is not configured.");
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
// Phone numbers (project-owned ProjectCallSMSConfig only — never global fallback)
// ----------------------------------------------------------------------------

#[tokio::test]
async fn phone_number_search_lists_the_numbers_twilio_offers() -> TestResult {
    let auth = TestAuthFixture::build()?;
    let twilio = twilio_answering(
        StatusCode::OK,
        r#"{"available_phone_numbers":[{"phone_number":"+15551230000","friendly_name":"(555) 123-0000","iso_country":"US"}]}"#,
    )
    .await?;
    let store = Arc::new(InMemoryPhoneNumberDataStore::new(
        &auth.project_id,
        ACCOUNT_SID,
        AUTH_TOKEN,
        Vec::new(),
    ));
    let state = NotificationRouterState {
        twilio_public_base_url: "https://oneuptime.example.com".to_owned(),
        twilio_api_base_url_override: Some(twilio.base_url.clone()),
        data_store: Some(Arc::clone(&store) as _),
        ..NotificationRouterState::default()
    }
    .with_auth_resolver(Arc::clone(&auth.resolver) as _);
    let app = router(state);
    let bearer = format!("Bearer {}", auth.owner_token);

    let reply = post_json_with_headers(
        &app,
        "/phone-number/search",
        &[("authorization", &bearer), ("tenantid", &auth.project_id)],
        &json!({
            "projectCallSMSConfigId": store.config.id,
            "countryCode": "us",
            "areaCode": "555"
        }),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(
        reply.json()?,
        json!({
            "availableNumbers": [
                { "phoneNumber": "+15551230000", "friendlyName": "(555) 123-0000", "country": "US" }
            ]
        })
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
    let auth = TestAuthFixture::build()?;
    let twilio = twilio_answering(
        StatusCode::CREATED,
        r#"{"sid":"PN77","phone_number":"+15551230000"}"#,
    )
    .await?;
    let store = Arc::new(InMemoryPhoneNumberDataStore::new(
        &auth.project_id,
        ACCOUNT_SID,
        AUTH_TOKEN,
        Vec::new(),
    ));
    let state = NotificationRouterState {
        twilio_public_base_url: "https://oneuptime.example.com".to_owned(),
        twilio_api_base_url_override: Some(twilio.base_url.clone()),
        data_store: Some(Arc::clone(&store) as _),
        ..NotificationRouterState::default()
    }
    .with_auth_resolver(Arc::clone(&auth.resolver) as _);
    let app = router(state);
    let bearer = format!("Bearer {}", auth.owner_token);

    let reply = post_json_with_headers(
        &app,
        "/phone-number/purchase",
        &[("authorization", &bearer), ("tenantid", &auth.project_id)],
        &json!({
            "incomingCallPolicyId": store.policy.id,
            "phoneNumber": "+15551230000",
            "voiceUrl": "https://attacker.example/hijack"
        }),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::OK);
    let body = reply.json()?;
    assert_eq!(body["success"], true);
    assert_eq!(body["phoneNumberId"], "PN77");
    assert_eq!(body["phoneNumber"], "+15551230000");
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
        Some("https://oneuptime.example.com/notification/incoming-call/voice")
    );
    Ok(())
}

#[tokio::test]
async fn phone_number_release_deletes_the_number_at_twilio() -> TestResult {
    let auth = TestAuthFixture::build()?;
    let twilio = twilio_answering(StatusCode::NO_CONTENT, "").await?;
    let store = Arc::new(InMemoryPhoneNumberDataStore::new(
        &auth.project_id,
        ACCOUNT_SID,
        AUTH_TOKEN,
        Vec::new(),
    ));
    store.rows.lock().push(PolicyPhoneNumberRow {
        id: uuid::Uuid::new_v4().to_string(),
        project_id: auth.project_id.clone(),
        incoming_call_policy_id: store.policy.id.clone(),
        project_call_sms_config_id: Some(store.config.id.clone()),
        phone_number: "+15551230000".to_owned(),
        call_provider_phone_number_id: Some("PN77".to_owned()),
    });
    let app = router(
        NotificationRouterState {
            twilio_api_base_url_override: Some(twilio.base_url.clone()),
            data_store: Some(Arc::clone(&store) as _),
            ..NotificationRouterState::default()
        }
        .with_auth_resolver(Arc::clone(&auth.resolver) as _),
    );
    let bearer = format!("Bearer {}", auth.owner_token);

    let reply = post_json_with_headers(
        &app,
        "/phone-number/release",
        &[("authorization", &bearer), ("tenantid", &auth.project_id)],
        &json!({ "incomingCallPolicyId": store.policy.id }),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.json()?["success"], true);
    let request = twilio.single_request()?;
    assert_eq!(request.method, "DELETE");
    assert_eq!(
        request.path,
        format!("/2010-04-01/Accounts/{ACCOUNT_SID}/IncomingPhoneNumbers/PN77.json")
    );
    Ok(())
}

#[tokio::test]
async fn phone_number_endpoints_answer_500_when_twilio_refuses() -> TestResult {
    let auth = TestAuthFixture::build()?;
    let twilio = twilio_answering(
        StatusCode::FORBIDDEN,
        r#"{"code":20008,"message":"Resource not accessible with Test Account Credentials"}"#,
    )
    .await?;
    let store = Arc::new(InMemoryPhoneNumberDataStore::new(
        &auth.project_id,
        ACCOUNT_SID,
        AUTH_TOKEN,
        Vec::new(),
    ));
    store.rows.lock().push(PolicyPhoneNumberRow {
        id: uuid::Uuid::new_v4().to_string(),
        project_id: auth.project_id.clone(),
        incoming_call_policy_id: store.policy.id.clone(),
        project_call_sms_config_id: Some(store.config.id.clone()),
        phone_number: "+15551239999".to_owned(),
        call_provider_phone_number_id: Some("PN77".to_owned()),
    });
    let app = router(
        NotificationRouterState {
            twilio_api_base_url_override: Some(twilio.base_url.clone()),
            data_store: Some(Arc::clone(&store) as _),
            ..NotificationRouterState::default()
        }
        .with_auth_resolver(Arc::clone(&auth.resolver) as _),
    );
    let bearer = format!("Bearer {}", auth.owner_token);
    let requests = [
        (
            "/phone-number/search",
            json!({ "projectCallSMSConfigId": store.config.id, "countryCode": "US" }),
        ),
        (
            "/phone-number/purchase",
            json!({ "incomingCallPolicyId": store.policy.id, "phoneNumber": "+15551230000" }),
        ),
        (
            "/phone-number/release",
            json!({ "incomingCallPolicyId": store.policy.id }),
        ),
    ];
    for (path, body) in requests {
        let reply = post_json_with_headers(
            &app,
            path,
            &[("authorization", &bearer), ("tenantid", &auth.project_id)],
            &body,
        )
        .await?;
        assert_unexplained(&reply)?;
    }
    Ok(())
}
