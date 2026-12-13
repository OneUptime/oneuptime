//! A push relay's `410` and `422` count as Expo's word about the push only in the shape
//! the relay gives them (Node `Common/Server/Services/PushNotificationService.ts`
//! `isRelayDeviceNotRegisteredAnswer`, `getRelayExpoRefusal`): the same status from a
//! proxy, or from a relay URL pointed somewhere else, says nothing about the device.

mod support;

use ou_notifications::{
    ExpoPlatform, ExpoPushClient, ExpoPushTarget, ExpoRelayOutcome, MessagingError,
    PushDeliveryLevel,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use support::{Answer, FakeServer};

async fn relay_answering(
    status: u16,
    body: &Value,
) -> Result<Result<ExpoRelayOutcome, MessagingError>, Box<dyn std::error::Error>> {
    relay_answering_with(Answer::json(status, body)).await
}

async fn relay_answering_with(
    answer: Answer,
) -> Result<Result<ExpoRelayOutcome, MessagingError>, Box<dyn std::error::Error>> {
    let server = FakeServer::start(vec![answer]).await?;
    let client = ExpoPushClient::new(&server.base, &server.base, None);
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

fn is_relay_error(outcome: &Result<ExpoRelayOutcome, MessagingError>, status: u16) -> bool {
    matches!(
        outcome,
        Err(MessagingError::Provider { provider, status_code, .. })
            if provider == "ExpoPush" && *status_code == status
    )
}

#[tokio::test]
async fn gone_needs_expos_device_not_registered() -> Result<(), Box<dyn std::error::Error>> {
    let gone = relay_answering(
        410,
        &json!({ "message": "gone", "details": { "error": "DeviceNotRegistered" } }),
    )
    .await?;
    assert!(matches!(gone, Ok(ExpoRelayOutcome::GoneDeactivate(_))));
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
    for body in [
        json!({ "message": "Message too big", "details": { "error": "MessageTooBig" } }),
        json!({ "message": "Expo refused it", "details": {} }),
    ] {
        let outcome = relay_answering(422, &body).await?;
        assert!(
            matches!(outcome, Ok(ExpoRelayOutcome::InvalidPayload(_))),
            "{body}"
        );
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
