//! The Expo message of each push, pinned to what Node's
//! `PushNotificationService.sendExpoPushBatch` handed Expo's client for the same
//! notification after `fitMessage` (`tests/fixtures/node_push/expo_messages.json`):
//! its channel on Android and on an iPhone, its category, its data and the
//! address it opens, its critical sound and volume, and its texts fitted.

use ou_notifications::{build_expo_message_json, ExpoPlatform, ExpoPushTarget, PushDeliveryLevel};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

#[derive(Deserialize)]
struct Fixture {
    token: String,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Case {
    name: String,
    device_type: String,
    message: NodeMessage,
    expo: Value,
}

/// Node's `PushNotificationMessage`, as the fixture gave it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NodeMessage {
    title: String,
    body: String,
    url: Option<String>,
    click_action: Option<String>,
    category_id: Option<String>,
    #[serde(default)]
    data: BTreeMap<String, String>,
    #[serde(default)]
    is_critical_alert: bool,
    critical_alert_sound: Option<String>,
    /// In percent, as Node keeps it.
    critical_alert_volume: Option<f32>,
}

#[test]
fn every_push_is_the_message_node_hands_expo() -> TestResult {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/node_push/expo_messages.json"
    );
    let fixture: Fixture = serde_json::from_str(&std::fs::read_to_string(path)?)?;
    assert!(fixture.cases.len() >= 10);
    for case in fixture.cases {
        let message = case.message;
        let target = ExpoPushTarget {
            to: fixture.token.clone(),
            title: message.title,
            body: message.body,
            url: message.url.or(message.click_action),
            level: if message.is_critical_alert {
                PushDeliveryLevel::Critical
            } else {
                PushDeliveryLevel::Standard
            },
            sound_name: message.critical_alert_sound,
            volume: message.critical_alert_volume.map(|percent| percent / 100.0),
            platform: if case.device_type == "ios" {
                ExpoPlatform::Ios
            } else {
                ExpoPlatform::Android
            },
            category_id: message.category_id,
            data: message.data,
        };
        assert_eq!(build_expo_message_json(&target), case.expo, "{}", case.name);
    }
    Ok(())
}
