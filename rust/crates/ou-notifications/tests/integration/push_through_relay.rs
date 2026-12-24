//! A server without an Expo access token sends its pushes to phones through the push relay of
//! another OneUptime server, of either making (#17098): what this server sends, and what it
//! makes of the answers, is held to what two Node servers said to each other
//! (`tests/fixtures/node_push/relay_exchanges.json`) and to this server's own relay.
use crate::router_support::router;
use crate::support::{Answer, FakeServer, TestResult};
use ou_http_kit::SsrfPolicy;
use ou_notifications::messaging_push::ExpoPushClient;
use ou_notifications::push_support::{
    build_expo_push_client, push_relay_receipts_url, send_push_to_device, DevicePushMessage,
    SinglePushDispatchResult,
};
use ou_notifications::router::NotificationRouterState;
use ou_notifications::sending_health::ServerSendingFailureScope;
use ou_notifications::PushDeliveryLevel;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::TcpListener;

const RECEIPT_ID: &str = "6e3c1a2b-4d5f-4a6b-9c7d-8e9f0a1b2c3d";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Exchanges {
    send_path: String,
    receipts_path: String,
    sends: Vec<Send>,
    receipts: Receipts,
}

#[derive(Deserialize)]
struct Send {
    name: String,
    push: Push,
    request: Value,
    answer: Recorded,
    node: Node,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Push {
    platform: String,
    sound_name: Option<String>,
    volume: Option<f32>,
}

#[derive(Deserialize)]
struct Recorded {
    status: u16,
    body: Value,
}

/// What the Node sender made of the answer: `owner` is whose fault a failure was.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Node {
    #[serde(default)]
    accepted: bool,
    receipt_id: Option<String>,
    failed: Option<String>,
    owner: Option<String>,
}

#[derive(Deserialize)]
struct Receipts {
    request: Value,
    answer: Recorded,
}

fn exchanges() -> Result<Exchanges, Box<dyn std::error::Error>> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/node_push/relay_exchanges.json"
    );
    Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
}

/// Sends the page the recording was made with to `token`.
async fn page(client: &ExpoPushClient, token: &str, push: &Push) -> SinglePushDispatchResult {
    send_push_to_device(
        &DevicePushMessage {
            device_token: token,
            device_type: Some(&push.platform),
            title: "Incident #42: Checkout is down",
            body: "A new incident has been created.",
            url: Some("https://oneuptime.test/dashboard/p/incidents/42"),
            level: if push.sound_name.is_some() {
                PushDeliveryLevel::Critical
            } else {
                PushDeliveryLevel::Standard
            },
            sound_name: push.sound_name.as_deref(),
            volume: push.volume,
            category_id: Some("ON_CALL_PAGE"),
            data: BTreeMap::from([
                ("type".to_owned(), "incident".to_owned()),
                ("incidentId".to_owned(), "42".to_owned()),
            ]),
            tag: None,
            icon: None,
            badge: None,
            require_interaction: true,
        },
        client,
        None,
        "",
        true,
        &SsrfPolicy::default(),
    )
    .await
}

#[tokio::test]
async fn a_push_through_nodes_relay_is_sent_and_read_as_node_does() -> TestResult {
    let recorded = exchanges()?;
    assert_eq!(recorded.sends.len(), 9);
    for case in recorded.sends {
        let name = &case.name;
        let relay =
            FakeServer::start(vec![Answer::json(case.answer.status, &case.answer.body)]).await?;
        let client =
            build_expo_push_client(None, Some(&format!("{}{}", relay.base, recorded.send_path)));
        let token = case.request["to"].as_str().ok_or("no token")?;
        let sent = page(&client, token, &case.push).await;

        let request = relay.request(0)?;
        assert_eq!(request.path, recorded.send_path, "{name}");
        assert_eq!(request.header("authorization"), "", "{name}");
        assert_eq!(request.json()?, case.request, "{name}");

        assert_eq!(sent.accepted, case.node.accepted, "{name}: {sent:?}");
        assert_eq!(sent.ticket_id, case.node.receipt_id, "{name}");
        assert!(sent.via_relay, "{name}");
        let owner = case.node.owner.as_deref();
        assert_eq!(sent.device_gone, owner == Some("device"), "{name}");
        assert_eq!(
            sent.server_failure.is_some(),
            matches!(owner, Some("server" | "throttled")),
            "{name}: {sent:?}"
        );
        assert_eq!(
            sent.server_failure == Some(ServerSendingFailureScope::Throttled),
            owner == Some("throttled"),
            "{name}: {sent:?}"
        );
        // The relay's own failure is worded here; what Expo said is said in Node's words.
        if let Some(words) = &case.node.failed {
            if !words.starts_with("Push relay error") {
                assert_eq!(&sent.status_message, words, "{name}");
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn nodes_relay_is_asked_for_receipts_and_heard_as_node_does() -> TestResult {
    let recorded = exchanges()?;
    let relay = FakeServer::start(vec![Answer::json(
        recorded.receipts.answer.status,
        &recorded.receipts.answer.body,
    )])
    .await?;
    let client =
        build_expo_push_client(None, Some(&format!("{}{}", relay.base, recorded.send_path)));
    let ids: Vec<String> = serde_json::from_value(recorded.receipts.request["ids"].clone())?;
    let receipts = client.poll_receipts(&ids).await?;

    let request = relay.request(0)?;
    assert_eq!(request.path, recorded.receipts_path);
    assert_eq!(request.json()?, recorded.receipts.request);
    let heard: BTreeMap<&str, (&str, Option<&str>)> = receipts
        .iter()
        .map(|receipt| {
            (
                receipt.ticket_id.as_str(),
                (receipt.status.as_str(), receipt.error_code.as_deref()),
            )
        })
        .collect();
    assert_eq!(
        heard,
        BTreeMap::from([
            (RECEIPT_ID, ("ok", None)),
            (
                "4a5b6c7d-1e2f-4a3b-8c4d-000000000002",
                ("error", Some("DeviceNotRegistered"))
            ),
        ])
    );
    Ok(())
}

/// This server as the push relay of others, sending to `expo`: the address of its send route.
async fn relay_before(expo: &FakeServer) -> Result<String, Box<dyn std::error::Error>> {
    let app = router(NotificationRouterState {
        push_relay_server_enabled: true,
        expo_client: Some(Arc::new(ExpoPushClient::new(
            format!("{}/push/send", expo.base),
            format!("{}/push/getReceipts", expo.base),
            Some(["relay", "expo", "access"].join("-")),
        ))),
        ..NotificationRouterState::default()
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let app = app.into_make_service_with_connect_info::<SocketAddr>();
        let _ = axum::serve(listener, app).await;
    });
    Ok(format!("http://{address}/api/notification/push-relay/send"))
}

#[tokio::test]
async fn a_push_reaches_the_phone_through_this_servers_own_relay() -> TestResult {
    let ticket = |ticket: Value| Answer::json(200, &json!({ "data": [ticket] }));
    let expo = FakeServer::start(vec![
        ticket(json!({ "status": "ok", "id": RECEIPT_ID })),
        ticket(json!({
            "status": "error",
            "message": "\"ExponentPushToken[gone]\" is not a registered push notification recipient",
            "details": { "error": "DeviceNotRegistered" }
        })),
        ticket(json!({
            "status": "error",
            "message": "Message too big",
            "details": { "error": "MessageTooBig" }
        })),
        Answer::json(200, &json!({ "data": { RECEIPT_ID: { "status": "ok" } } })),
    ])
    .await?;
    let client = build_expo_push_client(None, Some(&relay_before(&expo).await?));
    let ring = Push {
        platform: "android".to_owned(),
        sound_name: Some("siren".to_owned()),
        volume: Some(0.6),
    };

    let accepted = page(&client, "ExponentPushToken[here]", &ring).await;
    assert!(accepted.accepted, "{accepted:?}");
    assert_eq!(accepted.ticket_id.as_deref(), Some(RECEIPT_ID));
    let at_expo = expo.request(0)?.json()?;
    assert_eq!(at_expo.as_array().map(Vec::len), Some(1));
    assert_eq!(at_expo[0]["to"], "ExponentPushToken[here]");
    assert_eq!(at_expo[0]["title"], "Incident #42: Checkout is down");
    assert_eq!(at_expo[0]["sound"]["name"], "oneuptime_siren.wav");

    let gone = page(&client, "ExponentPushToken[gone]", &ring).await;
    assert!(!gone.accepted && gone.device_gone, "{gone:?}");
    assert_eq!(gone.error_code.as_deref(), Some("DeviceNotRegistered"));

    let too_big = page(&client, "ExponentPushToken[here]", &ring).await;
    assert!(!too_big.accepted && !too_big.device_gone, "{too_big:?}");
    assert_eq!(
        too_big.status_message,
        "Expo push notification failed: Message too big"
    );

    let receipts = client.poll_receipts(&[RECEIPT_ID.to_owned()]).await?;
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0].status, "ok");
    Ok(())
}

#[tokio::test]
async fn a_token_that_is_no_push_token_is_sent_nowhere() -> TestResult {
    let relay = FakeServer::start(vec![Answer::json(200, &json!({ "success": true }))]).await?;
    let client = build_expo_push_client(None, Some(&format!("{}/send", relay.base)));
    let plain = Push {
        platform: "ios".to_owned(),
        sound_name: None,
        volume: None,
    };
    let refused = page(&client, "not-a-push-token", &plain).await;
    assert!(!refused.accepted && !refused.device_gone);
    assert!(refused.server_outcome().is_none(), "{refused:?}");
    assert_eq!(relay.hits(), 0);
    Ok(())
}

#[test]
fn the_receipts_are_asked_beside_the_send_address() {
    for (send, receipts) in [
        (
            "https://ou.example/api/notification/push-relay/send",
            "https://ou.example/api/notification/push-relay/receipts",
        ),
        (
            "https://ou.example/push-relay/send/?key=1",
            "https://ou.example/push-relay/receipts?key=1",
        ),
        ("https://ou.example", "https://ou.example/receipts"),
    ] {
        assert_eq!(push_relay_receipts_url(send), receipts);
    }
}
