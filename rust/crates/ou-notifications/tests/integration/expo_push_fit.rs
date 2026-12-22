//! How much of a push's title and body is sent: Node's
//! `PushNotificationService.fitMessage` holds the title, the body and the data's texts
//! to `MAX_PUSH_TEXT_BYTES` (3,072) as JSON writes them, less what the rest of the data
//! takes as JSON (`{}`, or the address the push opens, which is never cut).

use ou_markdown::TRUNCATED_TEXT_NOTE;
use ou_notifications::{build_expo_message_json, ExpoPlatform, ExpoPushTarget, PushDeliveryLevel};
use serde_json::Value;
use std::collections::BTreeMap;

const LINK: &str = "https://oneuptime.example/incidents/7";

/// A push titled "Incident #7" (13 bytes as JSON) whose body is `body_len` bytes,
/// opening `url`, which its data carries too, as Node's pages carry it.
fn push(body_len: usize, url: Option<&str>) -> Value {
    build_expo_message_json(&ExpoPushTarget {
        to: "ExponentPushToken[abc]".to_owned(),
        title: "Incident #7".to_owned(),
        body: "B".repeat(body_len),
        url: url.map(str::to_owned),
        level: PushDeliveryLevel::Standard,
        sound_name: None,
        volume: None,
        platform: ExpoPlatform::Android,
        category_id: None,
        data: url
            .map(|url| BTreeMap::from([("url".to_owned(), url.to_owned())]))
            .unwrap_or_default(),
    })
}

fn is_cut(message: &Value) -> bool {
    message["body"]
        .as_str()
        .is_some_and(|body| body.ends_with(TRUNCATED_TEXT_NOTE))
}

#[test]
fn without_a_link_the_empty_data_takes_two_bytes() {
    // 13 + (3,055 + 2) = 3,070 = 3,072 - len("{}").
    assert_eq!(push(3_055, None)["body"], "B".repeat(3_055));
    // Sent whole, 3,071 bytes were over Node's budget.
    assert!(is_cut(&push(3_056, None)));
}

#[test]
fn a_link_takes_its_place_in_the_data_and_is_never_cut() {
    // len({"url":"https://oneuptime.example/incidents/7"}) = 47: 3,072 - 47 = 3,025.
    let whole = push(3_010, Some(LINK));
    assert_eq!(whole["body"], "B".repeat(3_010));
    let cut = push(3_011, Some(LINK));
    assert!(is_cut(&cut));
    assert_eq!(cut["data"]["url"], LINK);
}

#[test]
fn a_relative_link_that_is_no_address_is_one_of_the_texts() {
    // {"url":""} takes 10 bytes and "incidents/7" (13) is fitted with the title and body:
    // 13 + (3,034 + 2) + 13 = 3,062 = 3,072 - 10.
    let whole = push(3_034, Some("incidents/7"));
    assert_eq!(whole["body"], "B".repeat(3_034));
    assert_eq!(whole["data"]["url"], "incidents/7");
    assert!(is_cut(&push(3_035, Some("incidents/7"))));
}

#[test]
fn an_address_is_any_web_or_rooted_path() {
    for address in ["HTTP://a.example/x", "//a.example/x", "/incidents/7"] {
        let message = push(5_000, Some(address));
        assert_eq!(message["data"]["url"], address);
        assert!(is_cut(&message));
    }
}
