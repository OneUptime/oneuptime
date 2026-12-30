//! What a push relay answers a push with, and what is made of it (Node
//! `Common/Server/Services/PushNotificationService.ts` `sendViaRelay`,
//! `isRelayDeviceNotRegisteredAnswer`, `getRelayExpoRefusal`). A `410` and a `422` count as
//! Expo's word about the push only in the shape the relay gives them: the same status from a
//! proxy, or from a relay URL pointed somewhere else, says nothing about the device.
use crate::support::{Answer, FakeServer};
use ou_notifications::{
    ExpoPlatform, ExpoPushClient, ExpoPushTarget, ExpoPushTicket, MessagingError, PushDeliveryLevel,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;

type Outcome = Result<Vec<ExpoPushTicket>, MessagingError>;

async fn relay_answering(status: u16, body: &Value) -> Result<Outcome, Box<dyn std::error::Error>> {
    relay_answering_with(Answer::json(status, body)).await
}

async fn relay_answering_with(answer: Answer) -> Result<Outcome, Box<dyn std::error::Error>> {
    let server = FakeServer::start(vec![answer]).await?;
    let client = ExpoPushClient::through_relay(&server.base, &server.base);
    Ok(client
        .send_batch(&[ExpoPushTarget {
            to: "ExponentPushToken[abc]".to_owned(),
            title: "Incident #7".to_owned(),
            body: "API is down".to_owned(),
            url: None,
            level: PushDeliveryLevel::Critical,
            sound_name: None,
            volume: None,
            platform: ExpoPlatform::Android,
            category_id: None,
            data: BTreeMap::new(),
        }])
        .await)
}

fn is_relay_error(outcome: &Outcome, status: u16) -> bool {
    matches!(
        outcome,
        Err(MessagingError::Provider { provider, status_code, .. })
            if provider == "The push relay" && *status_code == status
    )
}

/// Expo's code in the one ticket of `outcome`, when Expo refused the push.
fn refusal_code(outcome: &Outcome) -> Option<&str> {
    match outcome.as_deref() {
        Ok([ticket]) if ticket.status == "error" => ticket.error_code.as_deref().or(Some("")),
        _ => None,
    }
}

#[tokio::test]
async fn gone_needs_expos_device_not_registered() -> Result<(), Box<dyn std::error::Error>> {
    let gone = relay_answering(
        410,
        &json!({ "message": "gone", "details": { "error": "DeviceNotRegistered" } }),
    )
    .await?;
    assert_eq!(refusal_code(&gone), Some("DeviceNotRegistered"));
    Ok(())
}

#[tokio::test]
async fn any_other_410_is_a_relay_error_and_the_device_is_kept(
) -> Result<(), Box<dyn std::error::Error>> {
    // Taking a proxy's 410 for a gone device stopped every page to that phone.
    for body in [
        json!("Gone"),
        json!({ "message": "This relay moved" }),
        json!({ "details": { "error": "MessageTooBig" } }),
        json!({ "details": ["DeviceNotRegistered"] }),
        json!([{ "details": { "error": "DeviceNotRegistered" } }]),
    ] {
        let outcome = relay_answering(410, &body).await?;
        assert!(is_relay_error(&outcome, 410), "{body}: {outcome:?}");
    }
    let html = relay_answering_with(Answer::new(410, "<html>Gone</html>")).await?;
    assert!(is_relay_error(&html, 410), "{html:?}");
    Ok(())
}

#[tokio::test]
async fn expos_refusal_needs_its_message_and_details() -> Result<(), Box<dyn std::error::Error>> {
    for (body, code) in [
        (
            json!({ "message": "Message too big", "details": { "error": "MessageTooBig" } }),
            "MessageTooBig",
        ),
        (json!({ "message": "Expo refused it", "details": {} }), ""),
    ] {
        let outcome = relay_answering(422, &body).await?;
        assert_eq!(refusal_code(&outcome), Some(code), "{body}: {outcome:?}");
    }
    Ok(())
}

#[tokio::test]
async fn any_other_422_is_a_relay_error() -> Result<(), Box<dyn std::error::Error>> {
    for body in [
        json!({ "details": { "error": "MessageTooBig" } }),
        json!({ "message": 42, "details": {} }),
        json!({ "message": "no details" }),
        json!({ "message": "listed", "details": [] }),
        json!({ "message": "empty code", "details": { "error": "" } }),
        json!({ "message": "null code", "details": { "error": null } }),
        json!({ "message": "number code", "details": { "error": 7 } }),
        json!(["Unprocessable"]),
    ] {
        let outcome = relay_answering(422, &body).await?;
        assert!(is_relay_error(&outcome, 422), "{body}: {outcome:?}");
    }
    Ok(())
}

#[tokio::test]
async fn an_accepted_answer_that_is_no_relays_is_an_error() -> Result<(), Box<dyn std::error::Error>>
{
    // PUSH_NOTIFICATION_RELAY_URL pointed at a web page: no push went anywhere.
    for answer in [
        Answer::new(200, "<html>Welcome</html>"),
        Answer::json(200, &json!(["ok"])),
        Answer::new(200, ""),
    ] {
        let outcome = relay_answering_with(answer).await?;
        assert!(is_relay_error(&outcome, 200), "{outcome:?}");
        let words = outcome.err().map(|e| e.to_string()).unwrap_or_default();
        assert_eq!(
            words,
            "The push relay returned HTTP 200: This is not the answer of a push relay. Check PUSH_NOTIFICATION_RELAY_URL."
        );
    }
    Ok(())
}

#[tokio::test]
async fn relay_refusal_repeats_only_its_words_and_never_html_or_raw_json(
) -> Result<(), Box<dyn std::error::Error>> {
    let html = relay_answering_with(Answer::new(410, "<html>Gone</html>")).await?;
    assert_eq!(
        html.err().map(|e| e.to_string()).as_deref(),
        Some("The push relay returned HTTP 410.")
    );

    let moved = relay_answering(410, &json!({ "message": "This relay moved" })).await?;
    assert_eq!(
        moved.err().map(|e| e.to_string()).as_deref(),
        Some("The push relay returned HTTP 410: This relay moved")
    );

    let err_field = relay_answering(400, &json!({ "error": "Invalid push token." })).await?;
    assert_eq!(
        err_field.err().map(|e| e.to_string()).as_deref(),
        Some("The push relay returned HTTP 400: Invalid push token.")
    );

    let no_words =
        relay_answering(422, &json!({ "details": { "error": "MessageTooBig" } })).await?;
    assert_eq!(
        no_words.err().map(|e| e.to_string()).as_deref(),
        Some("The push relay returned HTTP 422.")
    );
    Ok(())
}

#[tokio::test]
async fn a_receipt_id_is_kept_only_in_expos_form() -> Result<(), Box<dyn std::error::Error>> {
    for (receipt_id, kept) in [
        (json!("6e3c1a2b-4d5f"), Some("6e3c1a2b-4d5f")),
        (json!(""), None),
        (json!("a b"), None),
        (json!(7), None),
        (Value::Null, None),
    ] {
        let answer = json!({ "success": true, "receiptId": receipt_id });
        let tickets = relay_answering(200, &answer).await??;
        assert_eq!(tickets[0].status, "ok");
        assert_eq!(tickets[0].id.as_deref(), kept, "{answer}");
    }
    Ok(())
}
