//! Push tokens kept out of every message about a push that people read — the push log,
//! the on-call timeline — as Node's `PushNotificationService.withoutAnyPushToken` keeps
//! them out: replaced with `[push token]`, in time in line with the text (#7291).
use crate::support::{Answer, FakeServer};
use ou_notifications::{
    scrub_expo_push_tokens, ExpoPlatform, ExpoPushClient, ExpoPushTarget, PushDeliveryLevel,
};
use serde_json::json;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

#[test]
fn both_bracketed_forms_are_replaced_in_any_case() {
    assert_eq!(
        scrub_expo_push_tokens(
            "ExponentPushToken[aaa] and ExpoPushToken[bbb] and exponentpushtoken[ccc] and EXPOPUSHTOKEN[]"
        ),
        "[push token] and [push token] and [push token] and [push token]"
    );
}

#[test]
fn the_bare_uuid_form_is_replaced_where_it_stands_alone() {
    assert_eq!(
        scrub_expo_push_tokens("token 0F0E0D0C-0B0A-4000-8000-00000000000a is gone."),
        "token [push token] is gone."
    );
    assert_eq!(
        scrub_expo_push_tokens("\"0f0e0d0c-0b0a-4000-8000-000000000001\""),
        "\"[push token]\""
    );
    for kept in [
        "x0f0e0d0c-0b0a-4000-8000-000000000001",
        "0f0e0d0c-0b0a-4000-8000-000000000001_x",
        "0f0e0d0c-0b0a-4000-8000-0000000000012",
        "0f0e0d0c-0b0a-4000-8000_000000000001",
        "0f0e0d0c-0b0a-4000-8000-00000000000",
    ] {
        assert_eq!(scrub_expo_push_tokens(kept), kept);
    }
}

#[test]
fn an_unclosed_bracket_is_no_token_and_the_token_after_it_goes_alone() {
    assert_eq!(
        scrub_expo_push_tokens("ExpoPushToken[abc ExpoPushToken[def] rest"),
        "ExpoPushToken[abc [push token] rest"
    );
    assert_eq!(
        scrub_expo_push_tokens("ExpoPushToken[abc"),
        "ExpoPushToken[abc"
    );
    assert_eq!(
        scrub_expo_push_tokens("€ ExpoPushToken[é] €"),
        "€ [push token] €"
    );
}

#[test]
fn scrubbing_takes_time_in_line_with_the_text() {
    // Many "ExpoPushToken[" and no "]": read from each to the end, this took seconds.
    let text = "ExpoPushToken[".repeat(80_000);
    let started = Instant::now();
    assert_eq!(scrub_expo_push_tokens(&text), text);
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn expos_words_name_no_token_and_its_receipt_ids_are_kept(
) -> Result<(), Box<dyn std::error::Error>> {
    let server = FakeServer::start(vec![Answer::json(
        200,
        &json!({ "data": [
            { "status": "ok", "id": "0f0e0d0c-0b0a-4000-8000-000000000001" },
            {
                "status": "error",
                "message": "\"ExponentPushToken[abc]\" is not a registered push notification recipient",
                "details": { "error": "DeviceNotRegistered" }
            }
        ]}),
    )])
    .await?;
    let client = ExpoPushClient::new(&server.base, &server.base, None);
    let target = ExpoPushTarget {
        to: "ExponentPushToken[abc]".to_owned(),
        title: "t".to_owned(),
        body: "b".to_owned(),
        url: None,
        level: PushDeliveryLevel::Standard,
        sound_name: None,
        volume: None,
        platform: ExpoPlatform::Android,
        category_id: None,
        data: BTreeMap::new(),
    };
    let tickets = client.send_batch(&[target.clone(), target]).await?;
    assert_eq!(
        tickets[0].id.as_deref(),
        Some("0f0e0d0c-0b0a-4000-8000-000000000001")
    );
    assert_eq!(
        tickets[1].message.as_deref(),
        Some("\"[push token]\" is not a registered push notification recipient")
    );
    Ok(())
}

#[tokio::test]
async fn receipt_ids_are_kept_and_a_failed_answer_names_no_token(
) -> Result<(), Box<dyn std::error::Error>> {
    let server = FakeServer::start(vec![
        Answer::json(
            200,
            &json!({ "data": {
                "0f0e0d0c-0b0a-4000-8000-000000000001": { "status": "ok" },
                "0f0e0d0c-0b0a-4000-8000-000000000002": {
                    "status": "error",
                    "message": "\"ExponentPushToken[abc]\" is not a registered push notification recipient",
                    "details": { "error": "DeviceNotRegistered" }
                }
            }}),
        ),
        Answer::json(
            500,
            &json!({ "errors": [{ "message": "failed for 0f0e0d0c-0b0a-4000-8000-000000000002" }] }),
        ),
    ])
    .await?;
    let client = ExpoPushClient::new(&server.base, &server.base, None);
    let receipts = client
        .poll_receipts(&[
            "0f0e0d0c-0b0a-4000-8000-000000000001".to_owned(),
            "0f0e0d0c-0b0a-4000-8000-000000000002".to_owned(),
        ])
        .await?;
    assert_eq!(
        receipts[0].ticket_id,
        "0f0e0d0c-0b0a-4000-8000-000000000001"
    );
    assert_eq!(
        receipts[1].message.as_deref(),
        Some("\"[push token]\" is not a registered push notification recipient")
    );
    let failed = client.poll_receipts(&["r".to_owned()]).await;
    assert!(matches!(
        failed,
        Err(ou_notifications::MessagingError::Provider { message, .. }) if message == "failed for [push token]"
    ));
    Ok(())
}
