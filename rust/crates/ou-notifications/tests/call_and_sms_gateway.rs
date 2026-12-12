//! The installation's own SMS and call gateway: the `version: 1` request it is sent
//! (Node `Common/Types/CallAndSMS/CallAndSmsGatewayPayload.ts`) and how it is sent —
//! signed, at most 3 attempts, the outcome told in Node's words
//! (`CallAndSmsGatewayService.ts`, `SignedWebhookPost.ts`) — against a local fake gateway.

mod support;

use chrono::{TimeZone, Utc};
use ou_http_kit::sign_oneuptime_webhook;
use ou_markdown::{utf16_len, MAX_CALL_AND_SMS_GATEWAY_MESSAGE_LENGTH, TRUNCATED_TEXT_NOTE_PLAIN};
use ou_notifications::{
    build_call_and_sms_gateway_payload, AlternativeProviderConfig, AlternativeTelephonyDispatcher,
    CallAndSmsGatewayClient, CallAndSmsGatewayEvent, GatewayActionLinks, GatewayInLanguage,
    GatewayPayloadInput, TelephonyError, TelephonyProviderKind,
};
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::time::Duration;
use support::{hang_up_server, refused_url, Answer, FakeServer, TestResult};

fn input(event: CallAndSmsGatewayEvent) -> GatewayPayloadInput {
    GatewayPayloadInput {
        event,
        id: "6f1c2a9e-0000-4000-8000-000000000001".to_owned(),
        sent_at: Utc
            .with_ymd_and_hms(2026, 3, 4, 5, 6, 7)
            .single()
            .unwrap_or_default()
            + chrono::Duration::nanoseconds(89_123_456),
        to: Some("+15551112222".to_owned()),
        message: "Incident #7 is open.".to_owned(),
        is_sensitive: false,
        project: None,
        actions: None,
        in_language: None,
        status_callback_url: None,
    }
}

fn gateway(url: &str) -> CallAndSmsGatewayClient {
    let mut client = CallAndSmsGatewayClient::new(url, "gateway-secret");
    client.retry_delays = [Duration::from_millis(1), Duration::from_millis(1)];
    client
}

// ---------------------------------------------------------------- the request

#[test]
fn sms_request_is_nodes_version_1_payload() {
    let mut sms = input(CallAndSmsGatewayEvent::Sms);
    sms.is_sensitive = true;
    sms.project = Some(("p-1".to_owned(), "Acme".to_owned()));
    sms.actions = Some(GatewayActionLinks {
        acknowledge: "https://a.example/ack".to_owned(),
        escalate: "https://a.example/esc".to_owned(),
        resolve: "https://a.example/res".to_owned(),
    });
    assert_eq!(
        build_call_and_sms_gateway_payload(&sms),
        json!({
            "version": 1,
            "event": "sms",
            "id": "6f1c2a9e-0000-4000-8000-000000000001",
            "sentAt": "2026-03-04T05:06:07.089Z",
            "to": "+15551112222",
            "message": "Incident #7 is open.",
            "isSensitive": true,
            "project": { "id": "p-1", "name": "Acme" },
            "actions": {
                "acknowledge": "https://a.example/ack",
                "escalate": "https://a.example/esc",
                "resolve": "https://a.example/res"
            },
            "inLanguage": null
        })
    );
}

#[test]
fn sent_at_is_to_iso_string_with_milliseconds() {
    let payload = build_call_and_sms_gateway_payload(&input(CallAndSmsGatewayEvent::Sms));
    assert_eq!(payload["sentAt"], "2026-03-04T05:06:07.089Z");
}

#[test]
fn status_callback_url_is_there_only_when_there_is_one() {
    let mut sms = input(CallAndSmsGatewayEvent::Sms);
    assert!(build_call_and_sms_gateway_payload(&sms)
        .get("statusCallbackUrl")
        .is_none());
    sms.status_callback_url = Some(String::new());
    assert!(build_call_and_sms_gateway_payload(&sms)
        .get("statusCallbackUrl")
        .is_none());
    sms.status_callback_url = Some("https://a.example/status/tok".to_owned());
    assert_eq!(
        build_call_and_sms_gateway_payload(&sms)["statusCallbackUrl"],
        "https://a.example/status/tok"
    );
}

#[test]
fn call_carries_its_spoken_language_with_the_message_as_written() {
    let mut call = input(CallAndSmsGatewayEvent::Call);
    call.in_language = Some(GatewayInLanguage {
        language: " de ".to_owned(),
        message: "  Vorfall #7 ist offen.  ".to_owned(),
    });
    assert_eq!(
        build_call_and_sms_gateway_payload(&call)["inLanguage"],
        json!({ "language": "de", "message": "  Vorfall #7 ist offen.  " })
    );
}

#[test]
fn spoken_language_needs_a_language_a_message_and_a_call() {
    for (event, language, message) in [
        (CallAndSmsGatewayEvent::Call, " ", "Hallo"),
        (CallAndSmsGatewayEvent::Call, "de", "  "),
        (CallAndSmsGatewayEvent::Sms, "de", "Hallo"),
    ] {
        let mut request = input(event);
        request.in_language = Some(GatewayInLanguage {
            language: language.to_owned(),
            message: message.to_owned(),
        });
        assert_eq!(
            build_call_and_sms_gateway_payload(&request)["inLanguage"],
            Value::Null
        );
    }
}

#[test]
fn message_is_fitted_to_16384_characters() {
    let mut sms = input(CallAndSmsGatewayEvent::Sms);
    sms.message = "x".repeat(20_000);
    let payload = build_call_and_sms_gateway_payload(&sms);
    let message = payload["message"].as_str().unwrap_or_default();
    assert!(utf16_len(message) <= MAX_CALL_AND_SMS_GATEWAY_MESSAGE_LENGTH);
    assert!(message.ends_with(TRUNCATED_TEXT_NOTE_PLAIN));
}

#[test]
fn test_request_is_nodes_fixed_test_payload() {
    // Node buildCallAndSmsGatewayTestPayload: to nobody, asking for 2xx and nothing sent.
    let mut test = input(CallAndSmsGatewayEvent::Test);
    test.is_sensitive = true;
    test.status_callback_url = Some("https://a.example/cb".to_owned());
    assert_eq!(
        build_call_and_sms_gateway_payload(&test),
        json!({
            "version": 1,
            "event": "test",
            "id": "6f1c2a9e-0000-4000-8000-000000000001",
            "sentAt": "2026-03-04T05:06:07.089Z",
            "to": null,
            "message": "This is a test of your SMS and call gateway from OneUptime. Answer 2xx and send nothing.",
            "isSensitive": false,
            "project": null,
            "actions": null,
            "inLanguage": null
        })
    );
}

// ---------------------------------------------------------------- sending it

#[tokio::test]
async fn request_is_signed_and_its_delivery_told_in_nodes_words() -> TestResult {
    let server = FakeServer::start(vec![Answer::new(202, "")]).await?;
    let payload = build_call_and_sms_gateway_payload(&input(CallAndSmsGatewayEvent::Sms));
    let outcome = gateway(&server.base)
        .send(CallAndSmsGatewayEvent::Sms, &payload)
        .await;
    assert!(outcome.delivered);
    assert_eq!(outcome.status_code, Some(202));
    assert_eq!(outcome.attempts, 1);
    assert_eq!(
        outcome.message,
        "Sent to the SMS and call gateway (HTTP 202)."
    );
    let request = server.request(0)?;
    assert_eq!(request.header("content-type"), "application/json");
    assert_eq!(
        request.header("user-agent"),
        "OneUptime-CallAndSmsGateway/1.0"
    );
    assert_eq!(request.header("x-oneuptime-event"), "sms");
    assert_eq!(
        request.header("x-oneuptime-signature"),
        sign_oneuptime_webhook("gateway-secret", payload.to_string().as_bytes())
    );
    assert_eq!(request.json()?, payload);
    Ok(())
}

#[tokio::test]
async fn a_gateway_that_is_down_overloaded_or_slow_is_tried_again() -> TestResult {
    let server = FakeServer::start(vec![
        Answer::new(503, ""),
        Answer::new(429, ""),
        Answer::new(200, ""),
    ])
    .await?;
    let outcome = gateway(&server.base)
        .send(CallAndSmsGatewayEvent::Call, &json!({}))
        .await;
    assert!(outcome.delivered);
    assert_eq!(outcome.attempts, 3);
    assert_eq!(server.hits(), 3);
    assert_eq!(server.request(2)?.header("x-oneuptime-event"), "call");
    Ok(())
}

#[tokio::test]
async fn timeout_answer_is_tried_again_and_the_tries_are_told() -> TestResult {
    let server = FakeServer::start(vec![Answer::new(408, "")]).await?;
    let outcome = gateway(&server.base)
        .send(CallAndSmsGatewayEvent::Sms, &json!({}))
        .await;
    assert!(!outcome.delivered);
    assert_eq!(outcome.status_code, Some(408));
    assert_eq!(outcome.attempts, 3);
    assert_eq!(
        outcome.message,
        "Not delivered: the SMS and call gateway answered HTTP 408 (tried 3 times)."
    );
    Ok(())
}

#[tokio::test]
async fn a_refusal_is_not_tried_again() -> TestResult {
    let server = FakeServer::start(vec![Answer::new(400, "bad number")]).await?;
    let outcome = gateway(&server.base)
        .send(CallAndSmsGatewayEvent::Sms, &json!({}))
        .await;
    assert_eq!(outcome.attempts, 1);
    assert_eq!(server.hits(), 1);
    assert_eq!(
        outcome.message,
        "Not delivered: the SMS and call gateway answered HTTP 400."
    );
    Ok(())
}

#[tokio::test]
async fn an_unreachable_gateway_is_tried_three_times() -> TestResult {
    let outcome = gateway(&refused_url().await?)
        .send(CallAndSmsGatewayEvent::Sms, &json!({}))
        .await;
    assert!(!outcome.delivered);
    assert_eq!(outcome.status_code, None);
    assert_eq!(outcome.attempts, 3);
    assert_eq!(
        outcome.message,
        "Not delivered: the SMS and call gateway could not be reached (tried 3 times)."
    );
    Ok(())
}

#[tokio::test]
async fn any_failed_connection_is_tried_again_as_node_does() -> TestResult {
    // SignedWebhookPost.ts retries every transport error: the gateway's request names an
    // id, which a gateway that took it twice can tell.
    let (base, connections) = hang_up_server().await?;
    let outcome = gateway(&base)
        .send(CallAndSmsGatewayEvent::Sms, &json!({}))
        .await;
    assert_eq!(outcome.attempts, 3);
    assert_eq!(connections.load(Ordering::SeqCst), 3);
    Ok(())
}

#[tokio::test]
async fn a_request_over_200000_characters_is_not_sent() -> TestResult {
    let server = FakeServer::start(vec![Answer::new(200, "")]).await?;
    let outcome = gateway(&server.base)
        .send(
            CallAndSmsGatewayEvent::Sms,
            &json!({ "message": "x".repeat(200_000) }),
        )
        .await;
    assert!(!outcome.delivered);
    assert_eq!(outcome.attempts, 0);
    assert_eq!(
        outcome.message,
        "Not sent: the request for the SMS and call gateway is longer than 200000 characters."
    );
    assert_eq!(server.hits(), 0);
    Ok(())
}

#[tokio::test]
async fn request_length_is_counted_in_characters_not_bytes() -> TestResult {
    // 66,700 euro signs are 200,100 bytes but 66,700 characters (Node's `.length`).
    let server = FakeServer::start(vec![Answer::new(200, "")]).await?;
    let outcome = gateway(&server.base)
        .send(
            CallAndSmsGatewayEvent::Sms,
            &json!({ "message": "€".repeat(66_700) }),
        )
        .await;
    assert!(outcome.delivered);
    Ok(())
}

#[test]
fn gateway_waits_a_second_then_four_before_trying_again() {
    assert_eq!(
        CallAndSmsGatewayClient::new("https://gw.example", "s").retry_delays,
        [Duration::from_secs(1), Duration::from_secs(4)]
    );
    assert_eq!(
        AlternativeTelephonyDispatcher::default().gateway_retry_delays,
        [Duration::from_secs(1), Duration::from_secs(4)]
    );
}

// ---------------------------------------------------------------- through the dispatcher

fn gateway_config(base: &str) -> AlternativeProviderConfig {
    AlternativeProviderConfig {
        kind: TelephonyProviderKind::Gateway,
        base_url: base.to_owned(),
        api_key: "gateway-secret".to_owned(),
        api_secret: None,
        from: "+15550000000".to_owned(),
        region_or_plan: None,
        body_template: None,
    }
}

fn dispatcher() -> AlternativeTelephonyDispatcher {
    let mut dispatcher = AlternativeTelephonyDispatcher::new();
    dispatcher.gateway_retry_delays = [Duration::from_millis(1), Duration::from_millis(1)];
    dispatcher
}

#[tokio::test]
async fn dispatched_message_is_named_by_its_request_id() -> TestResult {
    // Node GatewaySmsProvider.ts: the provider message id is the request's id, which the
    // gateway's status callbacks name.
    let server = FakeServer::start(vec![Answer::new(202, "")]).await?;
    let result = dispatcher()
        .dispatch(&gateway_config(&server.base), "+1555", "Disk full", false)
        .await?;
    let sent = server.request(0)?.json()?;
    assert_eq!(result.provider, TelephonyProviderKind::Gateway);
    assert_eq!(result.status_code, 202);
    assert_eq!(result.external_id.as_deref(), sent["id"].as_str());
    assert_eq!(sent["event"], "sms");
    assert_eq!(sent["to"], "+1555");
    assert_eq!(sent["message"], "Disk full");
    Ok(())
}

#[tokio::test]
async fn dispatched_call_is_a_call_event() -> TestResult {
    let server = FakeServer::start(vec![Answer::new(200, "")]).await?;
    dispatcher()
        .dispatch(&gateway_config(&server.base), "+1555", "Disk full", true)
        .await?;
    assert_eq!(server.request(0)?.header("x-oneuptime-event"), "call");
    assert_eq!(server.request(0)?.json()?["event"], "call");
    Ok(())
}

#[tokio::test]
async fn undelivered_dispatch_is_a_provider_error_in_nodes_words() -> TestResult {
    let server = FakeServer::start(vec![Answer::new(500, "")]).await?;
    let error = dispatcher()
        .dispatch(&gateway_config(&server.base), "+1555", "hi", false)
        .await
        .err()
        .ok_or("undelivered")?;
    assert!(matches!(
        &error,
        TelephonyError::Provider { provider, status_code: 500, message }
            if provider == "Gateway"
                && message == "Not delivered: the SMS and call gateway answered HTTP 500 (tried 3 times)."
    ));
    Ok(())
}

#[tokio::test]
async fn unreachable_dispatch_is_a_bad_gateway() -> TestResult {
    let error = dispatcher()
        .dispatch(&gateway_config(&refused_url().await?), "+1555", "hi", false)
        .await
        .err()
        .ok_or("unreachable")?;
    assert!(matches!(
        &error,
        TelephonyError::Provider { status_code: 502, message, .. }
            if message.contains("could not be reached")
    ));
    Ok(())
}
