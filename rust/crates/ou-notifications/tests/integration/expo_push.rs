//! Pushes to the OneUptime app through Expo itself, against a local fake (through the push
//! relay: `push_through_relay.rs`):
//! the message Node's `PushNotificationService` sends (`getExpoDeliveryOptions`,
//! `buildExpoDataPayload`), its tickets and receipts, and push tokens kept out of
//! everything a person reads.
use crate::support::{refused_url, Answer, FakeServer, TestResult};
use ou_notifications::{
    build_expo_message_json, ExpoPlatform, ExpoPushClient, ExpoPushTarget, MessagingError,
    PushDeliveryLevel,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::Duration;

const TOKEN: &str = "ExponentPushToken[abcDEF123]";

fn target(level: PushDeliveryLevel) -> ExpoPushTarget {
    ExpoPushTarget {
        to: TOKEN.to_owned(),
        title: "Incident #7".to_owned(),
        body: "API is down".to_owned(),
        url: Some("https://oneuptime.example/incidents/7".to_owned()),
        level,
        sound_name: None,
        volume: None,
        platform: ExpoPlatform::Android,
        category_id: None,
        data: BTreeMap::new(),
    }
}

fn critical_with(sound_name: Option<&str>, volume: Option<f32>) -> Value {
    build_expo_message_json(&ExpoPushTarget {
        sound_name: sound_name.map(str::to_owned),
        volume,
        ..target(PushDeliveryLevel::Critical)
    })
}

// ---------------------------------------------------------------- the message

#[test]
fn standard_push_plays_the_default_sound_on_the_high_channel() {
    assert_eq!(
        build_expo_message_json(&target(PushDeliveryLevel::Standard)),
        json!({
            "to": TOKEN,
            "title": "Incident #7",
            "body": "API is down",
            "data": { "url": "https://oneuptime.example/incidents/7" },
            "sound": "default",
            "priority": "high",
            "channelId": "oncall_high"
        })
    );
}

#[test]
fn push_without_a_link_still_carries_data() {
    let message = build_expo_message_json(&ExpoPushTarget {
        url: None,
        ..target(PushDeliveryLevel::Standard)
    });
    assert_eq!(message["data"], json!({}));
}

#[test]
fn critical_push_breaks_through_focus_with_its_alarm_sound() {
    assert_eq!(
        critical_with(None, None),
        json!({
            "to": TOKEN,
            "title": "Incident #7",
            "body": "API is down",
            "data": { "url": "https://oneuptime.example/incidents/7" },
            "sound": { "critical": true, "name": "default", "volume": 1 },
            "priority": "high",
            "channelId": "oncall_critical",
            "interruptionLevel": "critical"
        })
    );
}

#[test]
fn critical_alarm_sound_names_its_ios_file_and_its_android_channel() {
    // Node CriticalAlertSound.ts: Android plays a channel's sound, not the payload's.
    for (sound, ios_file, android_channel) in [
        ("default", "default", "oncall_critical"),
        ("klaxon", "oneuptime_klaxon.wav", "oncall_critical_klaxon"),
        ("siren", "oneuptime_siren.wav", "oncall_critical_siren"),
        (
            "digital",
            "oneuptime_digital.wav",
            "oncall_critical_digital",
        ),
        (
            "smoke_alarm",
            "oneuptime_smoke_alarm.wav",
            "oncall_critical_smoke_alarm",
        ),
        ("rising", "oneuptime_rising.wav", "oncall_critical_rising"),
        ("air_horn", "default", "oncall_critical"),
    ] {
        let message = critical_with(Some(sound), None);
        assert_eq!(message["sound"]["name"], ios_file, "{sound}");
        assert_eq!(message["channelId"], android_channel, "{sound}");
    }
}

#[test]
fn critical_volume_is_a_tenth_to_full() {
    assert_eq!(
        critical_with(None, Some(0.0))["sound"]["volume"],
        json!(0.1)
    );
    assert_eq!(
        critical_with(None, Some(0.3))["sound"]["volume"],
        json!(0.3)
    );
    assert_eq!(critical_with(None, Some(7.5))["sound"]["volume"], json!(1));
}

#[test]
fn push_texts_are_fitted_keeping_the_link_whole() {
    let link = "https://oneuptime.example/incidents/7";
    // Node's pages carry the address in their data too, where it counts.
    let message = build_expo_message_json(&ExpoPushTarget {
        title: "T".repeat(3_000),
        body: "B".repeat(3_000),
        data: BTreeMap::from([("url".to_owned(), link.to_owned())]),
        ..target(PushDeliveryLevel::Standard)
    });
    let size = |field: &str| message[field].as_str().map_or(0, str::len);
    assert!(size("title") + size("body") + link.len() <= 3_072);
    assert_eq!(message["data"]["url"], link);
}

// ---------------------------------------------------------------- sending

#[tokio::test]
async fn pushes_go_in_chunks_of_100_with_the_access_token() -> TestResult {
    let tickets: Vec<Value> = (0..100)
        .map(|i| json!({ "status": "ok", "id": format!("t-{i}") }))
        .collect();
    let server = FakeServer::start(vec![
        Answer::json(200, &json!({ "data": tickets })),
        Answer::json(200, &json!({ "data": [{ "status": "ok", "id": "t-100" }] })),
    ])
    .await?;
    let client = ExpoPushClient::new(
        format!("{}/push/send", server.base),
        format!("{}/push/getReceipts", server.base),
        Some("expo-access".to_owned()),
    );
    let targets: Vec<ExpoPushTarget> = (0..101)
        .map(|_| target(PushDeliveryLevel::Standard))
        .collect();
    let tickets = client.send_batch(&targets).await?;
    assert_eq!(tickets.len(), 101);
    assert_eq!(tickets[100].id.as_deref(), Some("t-100"));
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].path, "/push/send");
    assert_eq!(requests[0].header("authorization"), "Bearer expo-access");
    assert_eq!(requests[0].json()?.as_array().map(Vec::len), Some(100));
    assert_eq!(requests[1].json()?.as_array().map(Vec::len), Some(1));
    assert_eq!(
        requests[0].json()?[0],
        build_expo_message_json(&target(PushDeliveryLevel::Standard))
    );
    Ok(())
}

#[tokio::test]
async fn tickets_carry_expos_status_id_code_and_words() -> TestResult {
    let server = FakeServer::start(vec![Answer::json(
        200,
        &json!({ "data": [
            { "status": "ok", "id": "0f0e0d0c-0b0a-4000-8000-000000000001" },
            {
                "status": "error",
                "message": "\"ExponentPushToken[abcDEF123]\" is not a registered push notification recipient",
                "details": { "error": "DeviceNotRegistered" }
            },
            {}
        ]}),
    )])
    .await?;
    let client = ExpoPushClient::new(&server.base, &server.base, None);
    let tickets = client
        .send_batch(&[(); 3].map(|()| target(PushDeliveryLevel::Standard)))
        .await?;
    assert_eq!(tickets[0].status, "ok");
    assert_eq!(
        tickets[0].id.as_deref(),
        Some("0f0e0d0c-0b0a-4000-8000-000000000001"),
        "a ticket's id is kept for its receipt"
    );
    assert_eq!(
        tickets[1].error_code.as_deref(),
        Some("DeviceNotRegistered")
    );
    let words = tickets[1].message.as_deref().unwrap_or_default();
    assert!(words.ends_with("is not a registered push notification recipient"));
    assert!(!words.contains("abcDEF123"), "{words}");
    assert_eq!(tickets[2].status, "error");
    assert_eq!(tickets[2].id, None);
    assert!(server.request(0)?.header("authorization").is_empty());
    Ok(())
}

#[tokio::test]
async fn an_answer_without_a_ticket_for_each_push_is_an_error() -> TestResult {
    let ticket = json!({ "status": "ok", "id": "t-1" });
    for (answer, got) in [(json!({}), "none"), (json!({ "data": [ticket] }), "1")] {
        let server = FakeServer::start(vec![Answer::json(200, &answer)]).await?;
        let client = ExpoPushClient::new(&server.base, &server.base, None);
        let pushes = [(); 2].map(|()| target(PushDeliveryLevel::Standard));
        let error = client.send_batch(&pushes).await.err().ok_or("no error")?;
        assert!(
            matches!(&error, MessagingError::Provider { message, .. }
                if *message == format!("Expected Expo to respond with 2 tickets but got {got}.")),
            "{error}"
        );
        let displayed = error.to_string();
        assert!(
            !displayed.contains('{') && !displayed.contains('['),
            "{displayed}"
        );
    }
    Ok(())
}

/// A client of `server` that asks it again at once.
fn patient_client(server: &FakeServer) -> ExpoPushClient {
    ExpoPushClient::new(&server.base, &server.base, None).with_first_wait(Duration::from_millis(1))
}

fn taken() -> Answer {
    Answer::json(200, &json!({ "data": [{ "status": "ok", "id": "t-1" }] }))
}

#[tokio::test]
async fn a_push_is_sent_again_while_expo_takes_none() -> TestResult {
    let busy = || Answer::new(429, "Too many requests.");
    let server = FakeServer::start(vec![busy(), busy(), taken()]).await?;
    let pushes = [target(PushDeliveryLevel::Critical)];
    let tickets = patient_client(&server).send_batch(&pushes).await?;
    assert_eq!(tickets[0].id.as_deref(), Some("t-1"));
    assert_eq!(server.hits(), 3);
    assert_eq!(server.request(2)?.body, server.request(0)?.body);

    // The third time it is given up.
    let server = FakeServer::start(vec![busy(), busy(), busy(), taken()]).await?;
    let given_up = patient_client(&server).send_batch(&pushes).await;
    assert!(matches!(
        given_up,
        Err(MessagingError::Provider {
            status_code: 429,
            ..
        })
    ));
    assert_eq!(server.hits(), 3);
    Ok(())
}

#[tokio::test]
async fn a_push_that_expo_refuses_is_not_sent_again() -> TestResult {
    for status in [400, 401] {
        let server = FakeServer::start(vec![Answer::new(status, "No."), taken()]).await?;
        let pushes = [target(PushDeliveryLevel::Standard)];
        let refused = patient_client(&server).send_batch(&pushes).await;
        assert!(
            matches!(&refused, Err(MessagingError::Provider { status_code, .. }) if *status_code == status),
            "{refused:?}"
        );
        assert_eq!(server.hits(), 1, "{status}");
    }
    Ok(())
}

#[tokio::test]
async fn a_failed_send_is_a_provider_error_without_tokens() -> TestResult {
    let server = FakeServer::start(vec![Answer::json(
        500,
        &json!({ "errors": [{ "code": "INTERNAL", "message": format!("Server Error for {TOKEN}") }] }),
    )])
    .await?;
    let error = patient_client(&server)
        .send_batch(&[target(PushDeliveryLevel::Standard)])
        .await
        .err()
        .ok_or("failed")?;
    assert!(
        matches!(
            &error,
            MessagingError::Provider { provider, status_code: 500, tries: 3, message, .. }
                if provider == "ExpoPush" && message == "Server Error for [push token]"
        ),
        "{error:?}"
    );
    Ok(())
}

#[tokio::test]
async fn expo_refusal_never_repeats_html_raw_json_or_access_token() -> TestResult {
    let access_token = "expo-secret-access-token-1234";
    let server = FakeServer::start(vec![
        Answer::new(400, "<html><body>Bad Request</body></html>"),
        Answer::json(
            200,
            &json!({
                "errors": [{
                    "code": "VALIDATION_ERROR",
                    "message": format!("Invalid {TOKEN} with {access_token}")
                }]
            }),
        ),
        Answer::json(200, &json!({ "errors": [{ "code": "VALIDATION_ERROR" }] })),
        Answer::new(200, "<html>Welcome</html>"),
        Answer::json(200, &json!({ "data": ["unexpected"] })),
    ])
    .await?;
    let client = ExpoPushClient::new(&server.base, &server.base, Some(access_token.to_owned()))
        .with_first_wait(Duration::from_millis(1));
    let one = [target(PushDeliveryLevel::Standard)];

    let html = client.send_batch(&one).await.err().ok_or("html error")?;
    assert_eq!(html.to_string(), "ExpoPush returned HTTP 400.");

    let words = client
        .send_batch(&one)
        .await
        .err()
        .ok_or("errors with message")?;
    assert_eq!(
        words.to_string(),
        "ExpoPush returned HTTP 200: Invalid [push token] with [redacted]"
    );

    let no_words = client
        .send_batch(&one)
        .await
        .err()
        .ok_or("errors without message")?;
    assert_eq!(no_words.to_string(), "ExpoPush returned HTTP 200.");

    let html_ok = client.send_batch(&one).await.err().ok_or("200 html")?;
    assert_eq!(html_ok.to_string(), "ExpoPush returned HTTP 200.");

    let bad_receipts = client
        .fetch_receipts(&["r-1".to_owned()])
        .await
        .err()
        .ok_or("bad receipts shape")?;
    assert_eq!(
        bad_receipts.to_string(),
        "ExpoReceipts returned HTTP 200: Expected Expo to respond with a map from receipt IDs to receipts."
    );
    Ok(())
}

#[tokio::test]
async fn unreachable_expo_is_a_transport_error_without_tokens() -> TestResult {
    let refused = refused_url().await?;
    let client = ExpoPushClient::new(format!("{refused}/send/{TOKEN}"), refused.to_string(), None)
        .with_first_wait(Duration::from_millis(1));
    let error = client
        .send_batch(&[target(PushDeliveryLevel::Standard)])
        .await
        .err()
        .ok_or("unreachable")?;
    assert!(matches!(&error, MessagingError::NotReached(m) if !m.contains("abcDEF123")));
    Ok(())
}

// ---------------------------------------------------------------- receipts

#[tokio::test]
async fn receipts_are_asked_for_300_ids_at_a_time() -> TestResult {
    let server = FakeServer::start(vec![
        Answer::json(
            200,
            &json!({ "data": {
                "0f0e0d0c-0b0a-4000-8000-000000000001": { "status": "ok" },
                "r-1": { "status": "error", "details": { "error": "MessageRateExceeded" } },
                "r-2": {}
            }}),
        ),
        Answer::json(200, &json!({})),
    ])
    .await?;
    let client = ExpoPushClient::new(
        format!("{}/send", server.base),
        format!("{}/receipts", server.base),
        Some("expo-access".to_owned()),
    );
    let ids: Vec<String> = (0..301).map(|i| format!("r-{i}")).collect();
    let mut receipts = client.poll_receipts(&ids).await?;
    receipts.sort_by(|a, b| a.ticket_id.cmp(&b.ticket_id));
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].path, "/receipts");
    assert_eq!(requests[0].header("authorization"), "Bearer expo-access");
    assert_eq!(
        requests[0].json()?["ids"].as_array().map(Vec::len),
        Some(300)
    );
    assert_eq!(requests[1].json()?, json!({ "ids": ["r-300"] }));
    assert_eq!(receipts.len(), 3);
    assert_eq!(
        receipts[0].ticket_id,
        "0f0e0d0c-0b0a-4000-8000-000000000001"
    );
    assert_eq!(receipts[0].status, "ok");
    assert_eq!(
        receipts[1].error_code.as_deref(),
        Some("MessageRateExceeded")
    );
    assert_eq!(receipts[2].status, "error");
    assert_eq!(receipts[2].error_code, None);
    Ok(())
}

#[tokio::test]
async fn a_failed_receipt_request_is_a_provider_error_without_tokens() -> TestResult {
    let server = FakeServer::start(vec![
        Answer::json(
            503,
            &json!({ "errors": [{ "message": format!("unavailable: {TOKEN}") }] }),
        ),
        Answer::new(503, "<html>Service Unavailable</html>"),
    ])
    .await?;
    let client = ExpoPushClient::new(&server.base, &server.base, None);
    let error = client
        .poll_receipts(&["r-1".to_owned()])
        .await
        .err()
        .ok_or("failed")?;
    assert!(
        matches!(
            &error,
            MessagingError::Provider { provider, status_code: 503, tries: 1, message, .. }
                if provider == "ExpoReceipts" && message == "unavailable: [push token]"
        ),
        "{error:?}"
    );
    assert!(server.request(0)?.header("authorization").is_empty());

    let html = client
        .poll_receipts(&["r-1".to_owned()])
        .await
        .err()
        .ok_or("html failed")?;
    assert_eq!(html.to_string(), "ExpoReceipts returned HTTP 503.");
    Ok(())
}

#[tokio::test]
async fn unreachable_receipts_are_a_transport_error() -> TestResult {
    let refused = refused_url().await?;
    let client = ExpoPushClient::new(refused.to_string(), refused.to_string(), None);
    assert!(matches!(
        client.poll_receipts(&["r-1".to_owned()]).await,
        Err(MessagingError::NotReached(_))
    ));
    Ok(())
}
