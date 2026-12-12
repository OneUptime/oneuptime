//! The push relay as Node serves it (`App/FeatureSet/Notification/API/PushRelay.ts`),
//! checked with the requests Node's own tests send
//! (`App/Tests/FeatureSet/Notification/PushRelay*.test.ts`): one page a request, `{
//! success, receiptId }` for a page Expo took, `410` for a device that is gone, `422`
//! for Expo's other refusals, the receipts route, its rate limits, and the `404` every
//! server that does not relay answers.

mod router_support;
mod support;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use ou_notifications::messaging_push::ExpoPushClient;
use ou_notifications::router::{
    read_push_relay_server_enabled, NotificationRouterState, PushRelayRateLimits, RelayRateLimiter,
    MAX_EXPO_PUSH_RECEIPT_IDS_PER_REQUEST, PUSH_RELAY_NOT_SERVED_MESSAGE,
    RELAY_RATE_LIMITER_MAX_ENTRIES, RELAY_RATE_LIMIT_PER_ADDRESS,
};
use router_support::{post_json, router, send, BoxError, Reply, TestResult};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use support::{Answer, FakeServer};
use tokio::net::TcpListener;

const PHONE_TOKEN: &str = "ExponentPushToken[relay-test-phone-00001]";
const OTHER_TOKEN: &str = "ExponentPushToken[relay-other-phone-0002]";
const RECEIPT_ID: &str = "6e3c1a2b-4d5f-4a6b-9c7d-8e9f0a1b2c3d";
const OTHER_RECEIPT_ID: &str = "4a5b6c7d-1e2f-4a3b-8c4d-000000000002";
const NOT_READY_RECEIPT_ID: &str = "4a5b6c7d-1e2f-4a3b-8c4d-000000000003";
const MOUNTS: [&str; 2] = ["/push-relay", "/api/notification/push-relay"];
const NOT_CONFIGURED: &str =
    "Push relay is not configured. EXPO_ACCESS_TOKEN is not set on this server.";
const DEVICE_GONE: &str = "Expo says this device is no longer registered for push notifications (DeviceNotRegistered): the mobile app was removed from it, or its push token is no longer valid.";
const UNEXPLAINED: &str = "The server ran into a problem it could not explain, so this did not finish. Try again, and if it keeps failing, give this reference to your administrator or OneUptime support: 0a1b2c3d.";
const REQUEST_ID: &str = "0a1b2c3d-relay-request";

/// The relay's Expo access token, made at run time.
fn access_token() -> String {
    ["relay", "expo", "access"].join("-")
}

fn expo_client(expo: &str, token: Option<String>) -> Arc<ExpoPushClient> {
    Arc::new(ExpoPushClient::new(
        format!("{expo}/--/api/v2/push/send"),
        format!("{expo}/--/api/v2/push/getReceipts"),
        token,
    ))
}

/// OneUptime's cloud: a relay, sending with its own Expo access token.
fn relay_state(expo: &str) -> NotificationRouterState {
    NotificationRouterState {
        push_relay_server_enabled: true,
        expo_client: Some(expo_client(expo, Some(access_token()))),
        expo_rate_limit_waits: [Duration::from_millis(1), Duration::from_millis(2)],
        ..NotificationRouterState::default()
    }
}

/// The page Node's tests relay.
fn page() -> Value {
    json!({
        "to": PHONE_TOKEN,
        "title": "Incident #42: Checkout is down",
        "body": "A new incident has been created.",
        "data": {},
        "sound": "default",
        "priority": "high",
        "channelId": "oncall_high",
    })
}

/// [`page`] with `changes` written over it; a `null` change takes the field out.
fn page_with(changes: Value) -> Value {
    let mut page = page();
    if let (Some(fields), Some(changes)) = (page.as_object_mut(), changes.as_object()) {
        for (name, value) in changes {
            if value.is_null() {
                fields.remove(name);
            } else {
                fields.insert(name.clone(), value.clone());
            }
        }
    }
    page
}

/// Expo's answer to a send: its one ticket.
fn ticket(ticket: Value) -> Answer {
    Answer::json(200, &json!({ "data": [ticket] }))
}

/// A fake Expo that takes every push, with [`RECEIPT_ID`] as its receipt.
async fn accepting_expo() -> Result<FakeServer, BoxError> {
    Ok(FakeServer::start(vec![ticket(json!({ "status": "ok", "id": RECEIPT_ID }))]).await?)
}

/// The messages the relay sent Expo in its `index`-th request.
fn sent_to_expo(expo: &FakeServer, index: usize) -> Result<Value, BoxError> {
    Ok(expo.request(index)?.json()?)
}

/// A `POST` of `body`, of the type `content_type`, to `path`.
async fn post_as(
    app: &axum::Router,
    path: &str,
    content_type: &str,
    body: &str,
) -> Result<Reply, BoxError> {
    let request = Request::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, content_type)
        .header("x-request-id", REQUEST_ID)
        .body(Body::from(body.to_owned()))?;
    send(app, request).await
}

/// A request from `address`, as the proxy in front of the server passes it on.
async fn post_from(
    app: &axum::Router,
    address: &str,
    path: &str,
    body: &Value,
) -> Result<Reply, BoxError> {
    let request = Request::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-forwarded-for", address)
        .body(Body::from(body.to_string()))?;
    send(app, request).await
}

// ----------------------------------------------------------------------------
// POST /send
// ----------------------------------------------------------------------------

#[tokio::test]
async fn a_page_expo_takes_is_answered_with_its_receipt_id_on_both_mounts() -> TestResult {
    let expo = accepting_expo().await?;
    let app = router(relay_state(&expo.base));

    for (index, mount) in MOUNTS.into_iter().enumerate() {
        let reply = post_json(&app, &format!("{mount}/send"), &page()).await?;

        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(
            reply.json()?,
            json!({ "success": true, "receiptId": RECEIPT_ID })
        );
        // One page, sent with the relay's own token, as Node hands it to Expo.
        let request = expo.request(index)?;
        assert_eq!(request.path, "/--/api/v2/push/send");
        assert_eq!(
            request.header("authorization"),
            format!("Bearer {}", access_token())
        );
        assert_eq!(
            sent_to_expo(&expo, index)?,
            json!([{
                "to": PHONE_TOKEN,
                "title": "Incident #42: Checkout is down",
                "body": "A new incident has been created.",
                "data": {},
                "sound": "default",
                "priority": "high",
                "channelId": "oncall_high",
            }])
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_critical_page_reaches_expo_whole() -> TestResult {
    let expo = accepting_expo().await?;
    let app = router(relay_state(&expo.base));

    let reply = post_json(
        &app,
        "/api/notification/push-relay/send",
        &page_with(json!({
            "sound": { "critical": true, "name": "default", "volume": 1 },
            "interruptionLevel": "critical",
            "channelId": "oncall_critical",
            "categoryId": "ON_CALL_PAGE",
        })),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(
        sent_to_expo(&expo, 0)?,
        json!([{
            "to": PHONE_TOKEN,
            "title": "Incident #42: Checkout is down",
            "body": "A new incident has been created.",
            "data": {},
            "sound": { "critical": true, "name": "default", "volume": 1 },
            "priority": "high",
            "channelId": "oncall_critical",
            "interruptionLevel": "critical",
            "categoryId": "ON_CALL_PAGE",
        }])
    );
    Ok(())
}

#[tokio::test]
async fn a_ticket_without_a_receipt_id_is_answered_success_alone() -> TestResult {
    for answer in [
        json!({ "status": "ok" }),
        json!({ "status": "ok", "id": "not a receipt id" }),
        json!({ "status": "pending", "id": RECEIPT_ID }),
    ] {
        let expo = FakeServer::start(vec![ticket(answer)]).await?;
        let app = router(relay_state(&expo.base));

        let reply = post_json(&app, "/push-relay/send", &page()).await?;

        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.json()?, json!({ "success": true }));
    }
    Ok(())
}

#[tokio::test]
async fn a_token_expo_says_is_gone_is_answered_410_without_the_token() -> TestResult {
    let expo = FakeServer::start(vec![ticket(json!({
        "status": "error",
        "message": format!("\"{PHONE_TOKEN}\" is not a registered push notification recipient"),
        "details": { "error": "DeviceNotRegistered", "expoPushToken": PHONE_TOKEN },
    }))])
    .await?;
    let app = router(relay_state(&expo.base));

    let reply = post_json(&app, "/api/notification/push-relay/send", &page()).await?;

    assert_eq!(reply.status, StatusCode::GONE);
    assert_eq!(
        reply.json()?,
        json!({ "message": DEVICE_GONE, "details": { "error": "DeviceNotRegistered" } })
    );
    assert!(!reply.text().contains(PHONE_TOKEN));
    Ok(())
}

#[tokio::test]
async fn every_other_refusal_is_answered_422_with_expos_code_and_words() -> TestResult {
    for (code, message) in [
        ("MessageTooBig", "Message too big"),
        ("MessageRateExceeded", "Too many messages to the device"),
        ("InvalidCredentials", "The push credentials are not valid"),
        ("MismatchSenderId", "The FCM sender id does not match"),
        ("ProviderError", "APNs failed"),
    ] {
        let expo = FakeServer::start(vec![ticket(json!({
            "status": "error",
            // The token it was for, and any other, is taken out.
            "message": format!("{message} ({PHONE_TOKEN}, {OTHER_TOKEN})"),
            "details": { "error": code, "expoPushToken": PHONE_TOKEN },
        }))])
        .await?;
        let app = router(relay_state(&expo.base));

        let reply = post_json(&app, "/push-relay/send", &page()).await?;

        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            reply.json()?,
            json!({
                "message": format!("{message} ([push token], [push token])"),
                "details": { "error": code },
            })
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_refusal_without_a_code_is_answered_422_with_its_words_and_empty_details() -> TestResult {
    for (refusal, message) in [
        (
            json!({ "status": "error", "message": "Something went wrong" }),
            "Something went wrong",
        ),
        (
            json!({ "status": "error", "message": "Refused", "details": { "error": "" } }),
            "Refused",
        ),
        (json!({ "status": "error", "message": 42 }), ""),
    ] {
        let expo = FakeServer::start(vec![ticket(refusal)]).await?;
        let app = router(relay_state(&expo.base));

        let reply = post_json(&app, "/push-relay/send", &page()).await?;

        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(reply.json()?, json!({ "message": message, "details": {} }));
    }
    Ok(())
}

#[tokio::test]
async fn expo_failing_is_a_server_error_naming_the_requests_reference() -> TestResult {
    for answer in [
        Answer::json(
            500,
            &json!({ "errors": [{ "code": "INTERNAL", "message": "down" }] }),
        ),
        Answer::new(200, "not json"),
        Answer::json(200, &json!({ "errors": [{ "code": "VALIDATION_ERROR" }] })),
        Answer::json(200, &json!({ "data": [] })),
        Answer::json(200, &json!({ "data": { "status": "ok" } })),
    ] {
        let expo = FakeServer::start(vec![answer]).await?;
        let app = router(relay_state(&expo.base));

        let reply = post_as(
            &app,
            "/push-relay/send",
            "application/json",
            &page().to_string(),
        )
        .await?;

        assert_eq!(reply.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            reply.json()?,
            json!({ "error": UNEXPLAINED, "reference": "0a1b2c3d" })
        );
    }
    Ok(())
}

#[tokio::test]
async fn expos_rate_limit_is_waited_out_twice_as_the_sdk_does() -> TestResult {
    let expo = FakeServer::start(vec![
        Answer::json(429, &json!({ "errors": [{ "code": "TOO_MANY_REQUESTS" }] })),
        Answer::json(429, &json!({ "errors": [{ "code": "TOO_MANY_REQUESTS" }] })),
        ticket(json!({ "status": "ok", "id": RECEIPT_ID })),
    ])
    .await?;
    let app = router(relay_state(&expo.base));

    let reply = post_json(&app, "/push-relay/send", &page()).await?;

    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(expo.hits(), 3);

    // A third 429 is a failure.
    let expo = FakeServer::start(vec![Answer::json(
        429,
        &json!({ "errors": [{ "code": "TOO_MANY_REQUESTS" }] }),
    )])
    .await?;
    let app = router(relay_state(&expo.base));

    let reply = post_json(&app, "/push-relay/send", &page()).await?;

    assert_eq!(reply.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(expo.hits(), 3);
    Ok(())
}

/// A server that takes connections and never answers them.
async fn silent_server() -> Result<(String, tokio::task::JoinHandle<()>), BoxError> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let task = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((socket, _)) = listener.accept().await {
            held.push(socket);
        }
    });
    Ok((base, task))
}

#[tokio::test]
async fn expo_not_answering_in_time_is_a_server_error() -> TestResult {
    let (expo, task) = silent_server().await?;
    let app = router(NotificationRouterState {
        expo_send_timeout: Duration::from_millis(200),
        expo_receipts_timeout: Duration::from_millis(200),
        ..relay_state(&expo)
    });

    let send_reply = post_json(&app, "/push-relay/send", &page()).await?;
    let receipts_reply = post_json(
        &app,
        "/push-relay/receipts",
        &json!({ "ids": [RECEIPT_ID] }),
    )
    .await?;
    task.abort();

    for reply in [send_reply, receipts_reply] {
        assert_eq!(reply.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(reply.json()?["reference"].is_string());
    }
    Ok(())
}

#[tokio::test]
async fn what_the_relay_cannot_send_is_refused_and_expo_is_not_asked() -> TestResult {
    let expo = accepting_expo().await?;
    let app = router(relay_state(&expo.base));
    let long_name = "a".repeat(101);

    for (request, refusal) in [
        (
            page_with(json!({ "to": null })),
            "Invalid or missing push token. Must be a valid Expo push token.",
        ),
        (
            page_with(json!({ "to": "not-a-push-token" })),
            "Invalid or missing push token. Must be a valid Expo push token.",
        ),
        (
            page_with(json!({ "to": 42 })),
            "Invalid or missing push token. Must be a valid Expo push token.",
        ),
        (
            page_with(json!({ "to": "a1b2c3d4_e5f6-7a8b-9c0d-e1f2a3b4c5d6" })),
            "Invalid or missing push token. Must be a valid Expo push token.",
        ),
        (
            page_with(json!({ "title": null, "body": null })),
            "At least one of 'title' or 'body' must be provided.",
        ),
        (
            page_with(json!({ "title": "", "body": false })),
            "At least one of 'title' or 'body' must be provided.",
        ),
        (
            json!({ "to": PHONE_TOKEN, "title": null, "body": 0 }),
            "At least one of 'title' or 'body' must be provided.",
        ),
        (
            page_with(json!({ "sound": 5 })),
            "Push notification sound must be a string, null, or a critical-alert object.",
        ),
        (
            page_with(json!({ "sound": ["default"] })),
            "Push notification sound must be a string, null, or a critical-alert object.",
        ),
        (
            page_with(json!({ "sound": long_name })),
            "Push notification sound name is too long.",
        ),
        (
            page_with(json!({ "sound": { "critical": "yes" } })),
            "Push notification sound 'critical' must be a boolean.",
        ),
        (
            page_with(json!({ "sound": { "name": 5 } })),
            "Push notification sound 'name' must be a string or null.",
        ),
        (
            page_with(json!({ "sound": { "name": long_name } })),
            "Push notification sound name is too long.",
        ),
        (
            page_with(json!({ "sound": { "volume": "loud" } })),
            "Push notification sound 'volume' must be a number between 0 and 1.",
        ),
        (
            page_with(json!({ "interruptionLevel": "urgent" })),
            "Push notification interruptionLevel must be one of: active, critical, passive, time-sensitive.",
        ),
        (
            page_with(json!({ "interruptionLevel": 1 })),
            "Push notification interruptionLevel must be one of: active, critical, passive, time-sensitive.",
        ),
    ] {
        let reply = post_json(&app, "/push-relay/send", &request).await?;

        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{request}");
        assert_eq!(reply.json()?, json!({ "error": refusal }));
    }
    assert_eq!(expo.hits(), 0);
    Ok(())
}

#[tokio::test]
async fn a_body_that_is_no_page_is_refused_as_express_reads_it() -> TestResult {
    let expo = accepting_expo().await?;
    let app = router(relay_state(&expo.base));

    // JSON that does not parse, or whose top level is no object or list.
    for (path, body) in [
        ("/push-relay/send", "{\"to\":"),
        ("/push-relay/send", "42"),
        ("/push-relay/send", "\"page\""),
        ("/push-relay/receipts", "{\"ids\":"),
    ] {
        let reply = post_as(&app, path, "application/json", body).await?;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
        assert_eq!(
            reply.error()?,
            "The request body is not valid JSON, so this did not finish. Check the JSON, and that the Content-Type header names what the body is, then send the request again."
        );
    }
    // An empty body, a list and a type Express does not read are a page with no token.
    let page_text = page().to_string();
    for (content_type, body) in [
        ("application/json", ""),
        ("application/json; charset=utf-8", "[]"),
        ("text/plain", page_text.as_str()),
    ] {
        let reply = post_as(&app, "/push-relay/send", content_type, body).await?;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
        assert_eq!(
            reply.error()?,
            "Invalid or missing push token. Must be a valid Expo push token."
        );
    }
    assert_eq!(expo.hits(), 0);

    // A form is read as Express reads it.
    let form = format!(
        "to={}&title=Incident&body=Down",
        url::form_urlencoded::byte_serialize(PHONE_TOKEN.as_bytes()).collect::<String>()
    );
    let reply = post_as(
        &app,
        "/push-relay/send",
        "application/x-www-form-urlencoded",
        &form,
    )
    .await?;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(sent_to_expo(&expo, 0)?[0]["title"], "Incident");
    Ok(())
}

#[tokio::test]
async fn the_sounds_a_page_arrives_with_reach_expo_as_node_passes_them() -> TestResult {
    let expo = accepting_expo().await?;
    let app = router(relay_state(&expo.base));
    let name_at_the_limit = "a".repeat(100);

    for (index, (sound, sent)) in [
        // Absent is the default sound; null asks for a silent push.
        (Value::Null, json!("default")),
        (json!({ "sound": null }), Value::Null),
        (json!({ "sound": "klaxon" }), json!("klaxon")),
        (json!({ "sound": {} }), json!({})),
        (
            json!({ "sound": { "critical": false, "name": null, "extra": 1 } }),
            json!({ "critical": false, "name": null }),
        ),
        (
            json!({ "sound": { "name": name_at_the_limit } }),
            json!({ "name": name_at_the_limit }),
        ),
        (
            json!({ "sound": { "volume": 0.4 } }),
            json!({ "volume": 0.4 }),
        ),
        (
            json!({ "sound": { "volume": 1.5 } }),
            json!({ "volume": 1 }),
        ),
        (
            json!({ "sound": { "volume": -0.5 } }),
            json!({ "volume": 0 }),
        ),
        (json!({ "sound": { "volume": 0 } }), json!({ "volume": 0 })),
    ]
    .into_iter()
    .enumerate()
    {
        let request = if sound.is_null() {
            page_with(json!({ "sound": null }))
        } else {
            let mut request = page();
            if let (Some(fields), Some(changes)) = (request.as_object_mut(), sound.as_object()) {
                fields.extend(changes.clone());
            }
            request
        };

        let reply = post_json(&app, "/push-relay/send", &request).await?;

        assert_eq!(reply.status, StatusCode::OK, "{request}");
        assert_eq!(
            sent_to_expo(&expo, index)?[0].get("sound"),
            Some(&sent),
            "{request}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn levels_categories_and_defaults_reach_expo_as_node_passes_them() -> TestResult {
    let expo = accepting_expo().await?;
    let app = router(relay_state(&expo.base));

    let requests = [
        page_with(
            json!({ "interruptionLevel": "time-sensitive", "categoryId": "ON_CALL_OBSERVER_PAGE" }),
        ),
        page_with(json!({ "interruptionLevel": null, "categoryId": "SOMETHING_ELSE" })),
        page_with(json!({ "categoryId": 7, "priority": "", "channelId": 0, "data": false })),
        page_with(json!({ "priority": null, "channelId": null, "data": null, "title": null })),
        page_with(
            json!({ "priority": "normal", "body": null, "title": 5, "data": { "incidentId": "inc-1" } }),
        ),
    ];
    for request in &requests {
        let reply = post_json(&app, "/push-relay/send", request).await?;
        assert_eq!(reply.status, StatusCode::OK, "{request}");
    }

    let sent = sent_to_expo(&expo, 0)?;
    assert_eq!(sent[0]["interruptionLevel"], "time-sensitive");
    assert_eq!(sent[0]["categoryId"], "ON_CALL_OBSERVER_PAGE");

    // An unknown category is left out, never refused: the page still goes.
    let sent = sent_to_expo(&expo, 1)?;
    assert!(sent[0].get("interruptionLevel").is_none());
    assert!(sent[0].get("categoryId").is_none());

    let sent = sent_to_expo(&expo, 2)?;
    assert!(sent[0].get("categoryId").is_none());
    assert_eq!(sent[0]["priority"], "high");
    assert_eq!(sent[0]["channelId"], "default");
    assert_eq!(sent[0]["data"], json!({}));

    let sent = sent_to_expo(&expo, 3)?;
    assert_eq!(sent[0]["priority"], "high");
    assert_eq!(sent[0]["channelId"], "default");
    assert_eq!(sent[0]["data"], json!({}));
    assert_eq!(sent[0]["title"], "");
    assert_eq!(sent[0]["body"], "A new incident has been created.");

    // A title that is no text is sent as its JSON text, which Expo takes.
    let sent = sent_to_expo(&expo, 4)?;
    assert_eq!(sent[0]["priority"], "normal");
    assert_eq!(sent[0]["title"], "5");
    assert_eq!(sent[0]["body"], "");
    assert_eq!(sent[0]["data"], json!({ "incidentId": "inc-1" }));
    Ok(())
}

#[tokio::test]
async fn a_page_too_big_for_expo_is_cut_to_fit_and_its_addresses_are_not() -> TestResult {
    let expo = accepting_expo().await?;
    let app = router(relay_state(&expo.base));
    let address = format!("https://oneuptime.com/dashboard/{}", "a".repeat(200));

    let reply = post_json(
        &app,
        "/push-relay/send",
        &page_with(json!({
            "body": "b".repeat(5000),
            "data": { "url": address, "monitorName": "m".repeat(2000), "count": 3 },
        })),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::OK);
    let sent = sent_to_expo(&expo, 0)?;
    let body = sent[0]["body"].as_str().ok_or("no body")?;
    let monitor = sent[0]["data"]["monitorName"]
        .as_str()
        .ok_or("no monitor name")?;
    assert!(body.ends_with("… (truncated — see OneUptime for the full text)"));
    assert!(monitor.ends_with('…'));
    assert_eq!(sent[0]["data"]["url"], address.as_str());
    assert_eq!(sent[0]["data"]["count"], 3);
    assert_eq!(sent[0]["title"], "Incident #42: Checkout is down");
    let texts = sent[0]["title"].to_string().len()
        + sent[0]["body"].to_string().len()
        + sent[0]["data"].to_string().len()
        - "\"\"".len();
    assert!(texts <= 3072, "{texts}");

    // Data that is no object goes as it came.
    let reply = post_json(
        &app,
        "/push-relay/send",
        &page_with(json!({ "data": ["a"] })),
    )
    .await?;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(sent_to_expo(&expo, 1)?[0]["data"], json!(["a"]));
    Ok(())
}

#[tokio::test]
async fn a_bare_expo_token_is_a_push_token_too() -> TestResult {
    let expo = accepting_expo().await?;
    let app = router(relay_state(&expo.base));

    for to in [
        "a1b2c3d4-e5f6-7a8b-9c0d-e1f2a3b4c5d6",
        "ExpoPushToken[relay-test-phone-00003]",
    ] {
        let reply = post_json(&app, "/push-relay/send", &page_with(json!({ "to": to }))).await?;
        assert_eq!(reply.status, StatusCode::OK, "{to}");
    }
    Ok(())
}

// ----------------------------------------------------------------------------
// POST /receipts
// ----------------------------------------------------------------------------

#[tokio::test]
async fn receipts_are_answered_by_id_without_a_token_and_none_for_one_not_ready() -> TestResult {
    let expo = FakeServer::start(vec![Answer::json(
        200,
        &json!({ "data": {
            RECEIPT_ID: { "status": "ok" },
            OTHER_RECEIPT_ID: {
                "status": "error",
                "message": format!("\"{PHONE_TOKEN}\" is not a registered push notification recipient"),
                "details": { "error": "DeviceNotRegistered", "expoPushToken": PHONE_TOKEN },
                "__debug": { "internal": "yes" },
            },
            "4a5b6c7d-1e2f-4a3b-8c4d-000000000004": { "status": "error", "message": 5, "details": ["x"] },
            "4a5b6c7d-1e2f-4a3b-8c4d-000000000005": { "status": "error", "details": { "error": "" } },
            "4a5b6c7d-1e2f-4a3b-8c4d-000000000006": { "status": "unknown" },
            "4a5b6c7d-1e2f-4a3b-8c4d-000000000007": "ok",
            "4a5b6c7d-1e2f-4a3b-8c4d-000000000008": { "status": "ok" },
        } }),
    )])
    .await?;
    let app = router(relay_state(&expo.base));
    let ids = json!([
        RECEIPT_ID,
        OTHER_RECEIPT_ID,
        NOT_READY_RECEIPT_ID,
        "4a5b6c7d-1e2f-4a3b-8c4d-000000000004",
        "4a5b6c7d-1e2f-4a3b-8c4d-000000000005",
        "4a5b6c7d-1e2f-4a3b-8c4d-000000000006",
        "4a5b6c7d-1e2f-4a3b-8c4d-000000000007",
        RECEIPT_ID,
    ]);

    let reply = post_json(
        &app,
        "/api/notification/push-relay/receipts",
        &json!({ "ids": ids }),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(
        reply.json()?,
        json!({ "receipts": {
            RECEIPT_ID: { "status": "ok" },
            OTHER_RECEIPT_ID: {
                "status": "error",
                "message": "\"[push token]\" is not a registered push notification recipient",
                "details": { "error": "DeviceNotRegistered" },
            },
            "4a5b6c7d-1e2f-4a3b-8c4d-000000000004": { "status": "error", "message": "" },
            "4a5b6c7d-1e2f-4a3b-8c4d-000000000005": { "status": "error", "message": "" },
        } })
    );
    // Each id is asked for once, with the relay's own token.
    let request = expo.request(0)?;
    assert_eq!(request.path, "/--/api/v2/push/getReceipts");
    assert_eq!(
        request.header("authorization"),
        format!("Bearer {}", access_token())
    );
    assert_eq!(
        request.json()?,
        json!({ "ids": [
            RECEIPT_ID,
            OTHER_RECEIPT_ID,
            NOT_READY_RECEIPT_ID,
            "4a5b6c7d-1e2f-4a3b-8c4d-000000000004",
            "4a5b6c7d-1e2f-4a3b-8c4d-000000000005",
            "4a5b6c7d-1e2f-4a3b-8c4d-000000000006",
            "4a5b6c7d-1e2f-4a3b-8c4d-000000000007",
        ] })
    );
    Ok(())
}

#[tokio::test]
async fn receipt_ids_that_are_no_list_of_receipt_ids_are_refused() -> TestResult {
    let expo = FakeServer::start(vec![Answer::json(200, &json!({ "data": {} }))]).await?;
    let app = router(relay_state(&expo.base));
    let too_many: Vec<String> = (0..=MAX_EXPO_PUSH_RECEIPT_IDS_PER_REQUEST)
        .map(|index| format!("4a5b6c7d-1e2f-4a3b-8c4d-{index:012}"))
        .collect();
    let not_a_list = "'ids' must be a list of the receipt ids the relay answered its sends with.";

    for (request, refusal) in [
        (json!({}), not_a_list),
        (json!({ "ids": RECEIPT_ID }), not_a_list),
        (json!({ "ids": [] }), not_a_list),
        (
            json!({ "ids": [RECEIPT_ID, "../send"] }),
            "Each receipt id must be a receipt id.",
        ),
        (
            json!({ "ids": [42] }),
            "Each receipt id must be a receipt id.",
        ),
        (
            json!({ "ids": ["a".repeat(129)] }),
            "Each receipt id must be a receipt id.",
        ),
        (
            json!({ "ids": too_many }),
            "At most 300 receipt ids can be asked for at once.",
        ),
    ] {
        let reply = post_json(&app, "/push-relay/receipts", &request).await?;

        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
        assert_eq!(reply.json()?, json!({ "error": refusal }));
    }
    assert_eq!(expo.hits(), 0);

    // 300 is one request to Expo; ids sent as a form are a list too.
    let reply = post_json(
        &app,
        "/push-relay/receipts",
        &json!({ "ids": &too_many[..MAX_EXPO_PUSH_RECEIPT_IDS_PER_REQUEST] }),
    )
    .await?;
    assert_eq!(reply.status, StatusCode::OK);
    let reply = post_as(
        &app,
        "/push-relay/receipts",
        "application/x-www-form-urlencoded",
        &format!("ids={RECEIPT_ID}&ids={OTHER_RECEIPT_ID}&ids={NOT_READY_RECEIPT_ID}"),
    )
    .await?;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.json()?, json!({ "receipts": {} }));
    assert_eq!(
        expo.request(1)?.json()?,
        json!({ "ids": [RECEIPT_ID, OTHER_RECEIPT_ID, NOT_READY_RECEIPT_ID] })
    );
    Ok(())
}

#[tokio::test]
async fn expo_failing_to_answer_receipts_is_a_server_error() -> TestResult {
    for answer in [
        Answer::json(500, &json!({ "errors": [{ "code": "INTERNAL" }] })),
        Answer::json(200, &json!({ "data": [] })),
        Answer::json(429, &json!({ "errors": [{ "code": "TOO_MANY_REQUESTS" }] })),
    ] {
        let expo = FakeServer::start(vec![answer]).await?;
        let app = router(relay_state(&expo.base));

        let reply = post_as(
            &app,
            "/push-relay/receipts",
            "application/json",
            &json!({ "ids": [RECEIPT_ID] }).to_string(),
        )
        .await?;

        assert_eq!(reply.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            reply.json()?,
            json!({ "error": UNEXPLAINED, "reference": "0a1b2c3d" })
        );
        // Receipts are not asked again after a 429, as the SDK does not.
        assert_eq!(expo.hits(), 1);
    }
    Ok(())
}

#[tokio::test]
async fn a_relay_without_an_expo_access_token_says_it_cannot_send() -> TestResult {
    let expo = accepting_expo().await?;
    for state in [
        NotificationRouterState {
            push_relay_server_enabled: true,
            ..NotificationRouterState::default()
        },
        NotificationRouterState {
            expo_client: Some(expo_client(&expo.base, None)),
            ..relay_state(&expo.base)
        },
        NotificationRouterState {
            expo_client: Some(expo_client(&expo.base, Some(String::new()))),
            ..relay_state(&expo.base)
        },
    ] {
        let app = router(state);
        let send_reply = post_json(&app, "/push-relay/send", &page()).await?;
        let receipts_reply = post_json(
            &app,
            "/push-relay/receipts",
            &json!({ "ids": [RECEIPT_ID] }),
        )
        .await?;

        for reply in [send_reply, receipts_reply] {
            assert_eq!(reply.status, StatusCode::BAD_REQUEST);
            assert_eq!(reply.json()?, json!({ "error": NOT_CONFIGURED }));
        }
    }
    assert_eq!(expo.hits(), 0);
    Ok(())
}

// ----------------------------------------------------------------------------
// A server that does not relay
// ----------------------------------------------------------------------------

/// A server with Expo credentials for its own pushes, which does not relay for others.
fn not_a_relay(expo: &str) -> NotificationRouterState {
    NotificationRouterState {
        push_relay_server_enabled: false,
        ..relay_state(expo)
    }
}

fn not_served() -> Value {
    json!({ "message": PUSH_RELAY_NOT_SERVED_MESSAGE })
}

#[tokio::test]
async fn a_server_that_does_not_relay_answers_404_every_way_in_and_never_asks_expo() -> TestResult {
    let expo = accepting_expo().await?;
    let app = router(not_a_relay(&expo.base));

    let mut ways_in: Vec<(&str, String)> = Vec::new();
    for mount in MOUNTS {
        for route in ["send", "receipts"] {
            for method in ["POST", "GET", "PUT", "PATCH", "DELETE"] {
                ways_in.push((method, format!("{mount}/{route}")));
            }
        }
        ways_in.push(("POST", mount.to_owned()));
        ways_in.push(("POST", format!("{mount}/")));
        ways_in.push(("POST", format!("{mount}/send/")));
        ways_in.push(("POST", format!("{mount}/send?relay=true")));
        ways_in.push(("POST", format!("{mount}/%73end")));
        ways_in.push(("POST", format!("{mount}/send/again")));
    }
    for (method, path) in ways_in {
        let request = Request::builder()
            .method(method)
            .uri(&path)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(page().to_string()))?;

        let reply = send(&app, request).await?;

        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{method} {path}");
        assert_eq!(reply.json()?, not_served(), "{method} {path}");
    }

    // A page Express would not read, or would refuse, is answered the same.
    let form = format!("to={PHONE_TOKEN}&title=Incident&body=Down");
    for (content_type, body) in [
        ("text/plain", page().to_string()),
        ("application/x-www-form-urlencoded", form),
        (
            "application/json",
            json!({ "to": "not-a-push-token" }).to_string(),
        ),
    ] {
        let reply = post_as(
            &app,
            "/api/notification/push-relay/send",
            content_type,
            &body,
        )
        .await?;
        assert_eq!(reply.status, StatusCode::NOT_FOUND);
        assert_eq!(reply.json()?, not_served());
    }

    // However often it is asked: never a 429.
    for _ in 0..70 {
        let reply = post_from(&app, "203.0.113.70", "/push-relay/send", &page()).await?;
        assert_eq!(reply.status, StatusCode::NOT_FOUND);
    }
    assert_eq!(expo.hits(), 0);
    Ok(())
}

#[tokio::test]
async fn json_a_server_that_does_not_relay_cannot_read_is_refused_first() -> TestResult {
    let expo = accepting_expo().await?;
    let app = router(not_a_relay(&expo.base));

    // The App's JSON parser reads a body before any router.
    let reply = post_as(&app, "/push-relay/send", "application/json", "{\"to\":").await?;

    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert!(reply
        .error()?
        .starts_with("The request body is not valid JSON"));
    assert_eq!(expo.hits(), 0);
    Ok(())
}

#[tokio::test]
async fn a_relay_answers_a_path_or_method_it_has_no_route_for_as_the_app_does() -> TestResult {
    let expo = accepting_expo().await?;
    let app = router(relay_state(&expo.base));

    for (method, path) in [
        ("POST", "/push-relay/send/again"),
        ("GET", "/api/notification/push-relay/send"),
        ("PUT", "/push-relay/receipts"),
        ("DELETE", "/push-relay"),
    ] {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .body(Body::empty())?;

        let reply = send(&app, request).await?;

        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{method} {path}");
        assert_eq!(
            reply.json()?,
            json!({ "message": format!("Page not found - {path}") })
        );
    }

    // Express answers a method no route of the App takes with a 404 of its own.
    let request = Request::builder()
        .method("PATCH")
        .uri("/push-relay/send")
        .body(Body::empty())?;
    let reply = send(&app, request).await?;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    assert!(reply.body.is_empty());
    assert_eq!(expo.hits(), 0);
    Ok(())
}

#[test]
fn the_relay_is_on_where_node_turns_it_on() {
    // Unset or blank: on only where billing is (OneUptime's cloud).
    assert!(read_push_relay_server_enabled(None, true));
    assert!(!read_push_relay_server_enabled(None, false));
    assert!(read_push_relay_server_enabled(Some("  "), true));
    assert!(read_push_relay_server_enabled(Some(" true "), false));
    // Anything but "true" never turns a relay on.
    assert!(!read_push_relay_server_enabled(Some("TRUE"), true));
    assert!(!read_push_relay_server_enabled(Some("false"), true));
    assert!(!read_push_relay_server_enabled(Some("1"), true));
}

// ----------------------------------------------------------------------------
// Rate limits
// ----------------------------------------------------------------------------

/// A relay without Expo credentials: every request it counts is answered `400`, so
/// counting needs no Expo.
fn counting_relay() -> NotificationRouterState {
    NotificationRouterState {
        push_relay_server_enabled: true,
        ..NotificationRouterState::default()
    }
}

#[tokio::test]
async fn sixty_requests_a_minute_from_an_address_then_429_and_receipts_apart() -> TestResult {
    let app = router(counting_relay());
    let rate_limited = json!({ "message": "Rate limit exceeded. Please try again later." });

    for _ in 0..RELAY_RATE_LIMIT_PER_ADDRESS {
        let reply = post_from(&app, "203.0.113.7", "/push-relay/send", &page()).await?;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    }
    for address in ["203.0.113.7", "::ffff:203.0.113.7"] {
        let reply = post_from(&app, address, "/push-relay/send", &page()).await?;
        assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS, "{address}");
        assert_eq!(reply.json()?, rate_limited);
    }

    // Another address, and the receipts route, have minutes of their own.
    let reply = post_from(&app, "203.0.113.8", "/push-relay/send", &page()).await?;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    let receipts = json!({ "ids": [RECEIPT_ID] });
    for _ in 0..RELAY_RATE_LIMIT_PER_ADDRESS {
        let reply = post_from(&app, "203.0.113.7", "/push-relay/receipts", &receipts).await?;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    }
    let reply = post_from(&app, "203.0.113.7", "/push-relay/receipts", &receipts).await?;
    assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(reply.json()?, rate_limited);

    // A client that cannot be placed shares the one "unknown" minute.
    for _ in 0..RELAY_RATE_LIMIT_PER_ADDRESS {
        let reply = post_json(&app, "/push-relay/send", &page()).await?;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    }
    let reply = post_json(&app, "/push-relay/send", &page()).await?;
    assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
    Ok(())
}

#[tokio::test]
async fn the_connection_a_request_comes_on_is_its_address_when_no_proxy_names_one() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let relay = format!("http://{}/push-relay/send", listener.local_addr()?);
    let app = router(counting_relay());
    let server = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()?;

    let mut statuses = Vec::new();
    for _ in 0..=RELAY_RATE_LIMIT_PER_ADDRESS {
        statuses.push(client.post(&relay).json(&page()).send().await?.status());
    }
    server.abort();

    let refused = statuses
        .iter()
        .filter(|status| **status == StatusCode::TOO_MANY_REQUESTS)
        .count();
    assert_eq!(refused, 1);
    assert_eq!(statuses.last(), Some(&StatusCode::TOO_MANY_REQUESTS));
    Ok(())
}

#[test]
fn an_ipv6_64_has_room_for_ten_servers_and_its_own_minute() {
    let limits = PushRelayRateLimits::default();
    let now = Instant::now();

    // Ten servers sharing one /64 each send their 60 pages a minute.
    for server in 1..=10 {
        for _ in 0..RELAY_RATE_LIMIT_PER_ADDRESS {
            assert!(!limits
                .send
                .is_refused(&format!("2001:db8:1:2::{server}"), now));
        }
    }
    // Then the /64 is over its minute, whatever address of it asks next, and those
    // refused are not counted against their address.
    assert!(limits.send.is_refused("2001:db8:1:2::ff", now));
    assert!(limits.send.is_refused("2001:db8:1:2::fe", now));
    assert!(!limits
        .send
        .per_address
        .is_over_limit("2001:db8:1:2::fe", now));
    // Another /64, and the receipts route, have minutes of their own.
    assert!(!limits.send.is_refused("2001:db8:1:3::1", now));
    assert!(!limits.receipts.is_refused("2001:db8:1:2::1", now));
    // A new minute starts a new count.
    let next_minute = now + Duration::from_secs(61);
    assert!(!limits.send.is_refused("2001:db8:1:2::ff", next_minute));
}

#[test]
fn an_address_over_its_own_minute_does_not_use_up_its_64s() {
    let limits = PushRelayRateLimits::default();
    let now = Instant::now();

    for _ in 0..RELAY_RATE_LIMIT_PER_ADDRESS {
        assert!(!limits.send.is_refused("2001:db8::1", now));
    }
    for _ in 0..100 {
        assert!(limits.send.is_refused("2001:db8::1", now));
    }
    // The /64 counted 60 of them: 540 more from its other addresses still go.
    for host in 2..=541 {
        assert!(!limits.send.is_refused(&format!("2001:db8::{host:x}"), now));
    }
    assert!(limits.send.is_refused("2001:db8::ffff", now));
}

#[test]
fn ipv4_addresses_are_never_counted_together() {
    let limits = PushRelayRateLimits::default();
    let now = Instant::now();

    for host in 1..=254 {
        for _ in 0..RELAY_RATE_LIMIT_PER_ADDRESS {
            assert!(!limits.send.is_refused(&format!("198.51.100.{host}"), now));
        }
    }
    assert!(limits.send.is_refused("198.51.100.1", now));
    assert!(limits.send.per_ipv6_network.is_empty());
}

#[test]
fn a_limiter_counts_a_minute_and_answers_without_counting() {
    let limiter = RelayRateLimiter::new(2, RELAY_RATE_LIMITER_MAX_ENTRIES);
    let now = Instant::now();

    assert!(!limiter.is_over_limit("k1", now));
    assert!(!limiter.is_rate_limited("k1", now));
    assert!(!limiter.is_rate_limited("k1", now));
    assert!(!limiter.is_over_limit("k1", now));
    assert!(limiter.is_rate_limited("k1", now));
    assert!(limiter.is_over_limit("k1", now));
    assert!(limiter.is_over_limit("k1", now));
    // Its minute over, it starts again.
    let later = now + Duration::from_secs(61);
    assert!(!limiter.is_over_limit("k1", later));
    assert!(!limiter.is_rate_limited("k1", later));
    assert_eq!(limiter.len(), 1);
}

#[test]
fn a_limiter_keeps_at_most_its_entries_forgetting_the_oldest_first() {
    let limiter = RelayRateLimiter::new(1, 3);
    let now = Instant::now();

    assert!(!limiter.is_rate_limited("k1", now));
    assert!(limiter.is_rate_limited("k1", now));
    assert!(!limiter.is_rate_limited("k2", now));
    assert!(!limiter.is_rate_limited("k3", now));
    assert!(limiter.is_over_limit("k1", now));

    assert!(!limiter.is_rate_limited("k4", now));
    assert_eq!(limiter.len(), 3);
    assert!(!limiter.is_over_limit("k1", now));

    // A key whose minute is over starts again as the newest.
    let later = now + Duration::from_secs(61);
    assert!(!limiter.is_rate_limited("k2", later));
    assert!(limiter.is_rate_limited("k2", later));
    assert!(!limiter.is_rate_limited("k5", later));
    assert!(!limiter.is_rate_limited("k6", later));
    assert!(limiter.is_over_limit("k2", later));
    assert_eq!(limiter.len(), 3);

    // A limiter of no entries still counts one.
    let tiny = RelayRateLimiter::new(1, 0);
    assert!(!tiny.is_rate_limited("k1", now));
    assert!(tiny.is_rate_limited("k1", now));
    assert_eq!(tiny.len(), 1);
}

#[test]
fn a_limiter_forgets_the_keys_whose_minute_is_over_every_five_minutes() {
    let limiter = RelayRateLimiter::new(60, RELAY_RATE_LIMITER_MAX_ENTRIES);
    let now = Instant::now();

    assert!(limiter.is_empty());
    for key in ["k1", "k2", "k3"] {
        assert!(!limiter.is_rate_limited(key, now));
    }
    assert!(!limiter.is_rate_limited("k4", now + Duration::from_secs(4 * 60)));
    assert_eq!(limiter.len(), 4);

    assert!(!limiter.is_rate_limited("k5", now + Duration::from_secs(5 * 60)));
    // k1 to k3 were forgotten; k4's minute is not over.
    assert_eq!(limiter.len(), 2);
}
