//! Notification methods an administrator manages for somebody else, custom
//! notification channels, project API keys, Telegram, and the "send a test"
//! routes of the workspace and webhook channels.

use crate::channel_verification::{live_row, row, CODE, OTHER_ROW, ROW};
use crate::support::*;
use axum::http::StatusCode;
use ou_db_pg::enterprise_features::{COMMUNITY_EDITION_MESSAGE, LICENSE_REQUIRED_MESSAGE};
use ou_db_pg::{UserPermission, UserTenantAccessPermission};
use ou_domain_core::users::CHANNEL_NOT_FOUND_MESSAGE;
use ou_domain_core::users::CHANNEL_NO_ITEM_MESSAGE;
use ou_domain_core::users::{mint_telegram_verification_token, telegram_token_issued_at_ms};
use ou_domain_core::{
    ApiKeyRecord, CoreDomainConfig, CustomNotificationChannelRecord, EnterpriseFeatures,
    TelegramChannelRecord, TestableChannelRecord, VerificationChannelKind,
};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

const API_KEY: &str = "6d000000-0000-4000-8000-0000000000a1";

fn admin_methods(user: &str) -> String {
    format!("/api/user-notification-method-admin/user/{user}")
}

fn admin_method(user: &str, kind: &str, id: &str) -> String {
    format!("/api/user-notification-method-admin/user/{user}/{kind}/{id}")
}

#[tokio::test]
async fn managing_somebody_elses_methods_takes_a_project_owner_or_admin() -> TestResult {
    let fx = Fixture::new()?;
    fx.store.insert_notification_channel(live_row(
        &fx,
        VerificationChannelKind::Sms,
        ROW,
        OWNER,
        CODE,
    ));
    let cases = [
        (
            fx.get(&admin_methods(OWNER)),
            "Only Project Owners or Admins can manage another user's notification methods.",
        ),
        (
            fx.post(&admin_methods(OWNER)),
            "Only Project Owners or Admins can add notification methods for another user.",
        ),
        (
            fx.get(&format!(
                "{}/deletion-impact",
                admin_method(OWNER, "sms", ROW)
            )),
            "Only Project Owners or Admins can inspect deletion impact.",
        ),
        (
            fx.post(&format!(
                "{}/resend-verification-code",
                admin_method(OWNER, "sms", ROW)
            )),
            "Only Project Owners or Admins can resend verification codes for another user.",
        ),
        (
            fx.put(&admin_method(OWNER, "sms", ROW)),
            "Only Project Owners or Admins can update notification methods.",
        ),
        (
            fx.delete(&admin_method(OWNER, "sms", ROW)),
            "Only Project Owners or Admins can delete notification methods.",
        ),
    ];
    for (call, refused) in cases {
        call.by_member()
            .json(json!({ "methodType": "sms", "address": "+15550000000" }))
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, refused);
    }
    assert!(fx
        .store
        .get_notification_channel(VerificationChannelKind::Sms, ROW)
        .await?
        .is_some());
    Ok(())
}

/// The dialog in which somebody deletes a method of their own asks as well (#18749).
#[tokio::test]
async fn everybody_may_ask_what_the_removal_of_their_own_method_costs() -> TestResult {
    let fx = Fixture::new()?;
    let number = channel(VerificationChannelKind::Sms, ROW, MEMBER);
    fx.store.insert_notification_channel(number);
    let impact = format!("{}/deletion-impact", admin_method(MEMBER, "SMS", ROW));
    let reply = fx.get(&impact).by_member().send().await?;
    reply.assert_ok();
    assert_eq!(reply.json["verifiedMethodCountAfterDeletion"], 0);
    assert_eq!(reply.json["reachability"], "NotReachable");
    Ok(())
}

#[tokio::test]
async fn a_method_route_refuses_unknown_kinds_and_malformed_ids() -> TestResult {
    let fx = Fixture::new()?;
    for (call, message) in [
        (
            fx.get(&format!(
                "{}/deletion-impact",
                admin_method(MEMBER, "fax", ROW)
            )),
            "Invalid methodType.",
        ),
        (
            fx.get(&format!(
                "{}/deletion-impact",
                admin_method(MEMBER, "sms", "x")
            )),
            "Invalid method ID.",
        ),
        (
            fx.get(&format!(
                "{}/deletion-impact",
                admin_method("x", "sms", ROW)
            )),
            "Invalid user ID.",
        ),
        (
            fx.post(&format!(
                "{}/resend-verification-code",
                admin_method(MEMBER, "fax", ROW)
            )),
            "Invalid methodType.",
        ),
        (
            fx.put(&admin_method(MEMBER, "fax", ROW)),
            "Invalid methodType.",
        ),
        (
            fx.delete(&admin_method(MEMBER, "fax", ROW)),
            "Invalid methodType.",
        ),
        (fx.get(&admin_methods("x")), "Invalid user ID."),
    ] {
        call.by_owner()
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, message);
    }
    Ok(())
}

/// The method type in the path is read as Node names it or as the
/// channel's route does, in any case.
#[tokio::test]
async fn a_method_type_is_read_in_either_spelling() -> TestResult {
    let fx = Fixture::new()?;
    let spellings = [
        (VerificationChannelKind::Email, ["Email", "user-email"]),
        (VerificationChannelKind::Sms, ["SMS", "user-sms"]),
        (VerificationChannelKind::Call, ["call", "USER-CALL"]),
        (
            VerificationChannelKind::WhatsApp,
            ["WhatsApp", "user-whatsapp"],
        ),
        (
            VerificationChannelKind::IncomingCallNumber,
            ["incoming-call-number", "user-incoming-call-number"],
        ),
    ];
    for (kind, names) in spellings {
        // No rule names an incoming-call number.
        let rules = if kind == VerificationChannelKind::IncomingCallNumber {
            0
        } else {
            3
        };
        let mut method = channel(kind, ROW, MEMBER);
        method.referenced_by_rules_count = rules;
        fx.store.insert_notification_channel(method);
        for name in names {
            let reply = fx
                .get(&format!(
                    "{}/deletion-impact",
                    admin_method(MEMBER, name, ROW)
                ))
                .by_owner()
                .send()
                .await?;
            reply.assert_ok();
            assert_eq!(
                reply.json,
                json!({
                    "rulesDeletedCount": rules,
                    "coverageLostCount": if rules > 0 { 1 } else { 0 },
                    "verifiedMethodCountAfterDeletion": 0,
                    "reachability": "NotReachable",
                    "isFallbackEnabled": true,
                    "isTruncated": false,
                }),
                "{name}"
            );
        }
        fx.store.delete_notification_channel(kind, ROW).await?;
    }
    Ok(())
}

/// An administrator's add writes the row unverified and sends its code to
/// the address itself, so only the person holding the device can verify it.
#[tokio::test]
async fn an_administrator_adds_an_unverified_method_with_a_code_on_its_way() -> TestResult {
    let fx = Fixture::new()?;
    let uri = admin_methods(MEMBER);
    for (body, message) in [
        (
            json!({ "methodType": "fax", "value": "x" }),
            "Invalid methodType.",
        ),
        (
            json!({ "methodType": "sms", "value": " " }),
            "value is required.",
        ),
    ] {
        fx.post(&uri)
            .by_owner()
            .json(body)
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, message);
    }

    let reply = fx
        .post(&uri)
        .by_owner()
        .json(json!({ "methodType": "sms", "value": " +15551230100 " }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json["methodType"], "SMS");
    assert_eq!(
        reply.json["maskedIdentifier"],
        "+1 \u{2022}\u{2022}\u{2022} \u{2022}\u{2022}\u{2022} 0100"
    );
    assert_eq!(reply.json["isVerified"], false);
    assert_eq!(reply.json["isAddedByAdmin"], true);
    assert_eq!(reply.json["isAdminAddable"], true);
    assert!(!reply.json.to_string().contains("+15551230100"));
    let id = reply.json["methodId"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let added = row(&fx, VerificationChannelKind::Sms, &id).await?;
    assert_eq!(
        (added.project_id.as_str(), added.user_id.as_str()),
        (PROJECT, MEMBER)
    );
    assert!(added.verification_code_digest.is_some());
    assert_eq!(added.verification_code_sent_at_ms, Some(fx.now_ms()));

    // Nobody outside the project can be given one.
    fx.post(&admin_methods(OUTSIDER))
        .by_owner()
        .json(json!({ "methodType": "email", "address": "o@else.test" }))
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, CHANNEL_NOT_FOUND_MESSAGE);
    fx.post(&uri)
        .with_read_only_api_key()
        .json(json!({ "methodType": "sms", "address": "+15550000000" }))
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "This credential is read-only and cannot perform write operations.",
        );
    Ok(())
}

/// A method of another user, or in another project, is not reachable
/// through somebody else's path.
#[tokio::test]
async fn a_method_is_only_reached_through_its_own_user_and_project() -> TestResult {
    let fx = Fixture::new()?;
    let kind = VerificationChannelKind::Email;
    fx.store
        .insert_notification_channel(live_row(&fx, kind, ROW, OWNER, CODE));
    let mut elsewhere = channel(kind, OTHER_ROW, MEMBER);
    elsewhere.project_id = OTHER_PROJECT.to_string();
    fx.store.insert_notification_channel(elsewhere);

    for (user, id) in [(MEMBER, ROW), (MEMBER, OTHER_ROW)] {
        fx.get(&format!(
            "{}/deletion-impact",
            admin_method(user, "email", id)
        ))
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::NOT_FOUND, "Notification method not found.");
        fx.post(&format!(
            "{}/resend-verification-code",
            admin_method(user, "email", id)
        ))
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, CHANNEL_NOT_FOUND_MESSAGE);
        fx.put(&admin_method(user, "email", id))
            .by_owner()
            .json(json!({ "address": "x@y.test" }))
            .send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, "Notification method not found.");
        fx.delete(&admin_method(user, "email", id))
            .by_owner()
            .send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, "Notification method not found.");
    }
    assert!(fx
        .store
        .get_notification_channel(kind, ROW)
        .await?
        .is_some());
    assert!(fx
        .store
        .get_notification_channel(kind, OTHER_ROW)
        .await?
        .is_some());
    Ok(())
}

#[tokio::test]
async fn an_administrator_resends_a_code_and_deletes_a_method() -> TestResult {
    let fx = Fixture::new()?;
    let kind = VerificationChannelKind::Call;
    fx.store
        .insert_notification_channel(channel(kind, ROW, MEMBER));

    let reply = fx
        .post(&format!(
            "{}/resend-verification-code",
            admin_method(MEMBER, "call", ROW)
        ))
        .by_owner()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({}));
    assert_eq!(
        row(&fx, kind, ROW).await?.verification_code_sent_at_ms,
        Some(fx.now_ms())
    );

    let reply = fx
        .delete(&admin_method(MEMBER, "call", ROW))
        .by_owner()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({}));
    assert!(fx
        .store
        .get_notification_channel(kind, ROW)
        .await?
        .is_none());
    Ok(())
}

/// A number or address that an administrator gives somebody is sent a code at once, so each is
/// counted as one that they add themselves is: within fifteen minutes the sixth of a kind is
/// refused, whether it is a new method's or takes the place of another's, and changes nothing.
/// Other kinds of theirs, and other people, are not held up.
#[tokio::test]
async fn an_administrator_gives_somebody_only_so_many_new_numbers() -> TestResult {
    let fx = Fixture::new()?;
    let kind = VerificationChannelKind::Sms;
    fx.store
        .insert_notification_channel(channel(kind, ROW, MEMBER));
    let change = |end: u8| {
        fx.put(&admin_method(MEMBER, "sms", ROW))
            .by_owner()
            .json(json!({ "value": format!("+1555999000{end}") }))
            .send()
    };
    let add = |user: &str, method_type: &str| {
        fx.post(&admin_methods(user))
            .by_owner()
            .json(json!({ "methodType": method_type, "value": "+15559990009" }))
            .send()
    };
    for end in 0..5 {
        change(end).await?.assert_ok();
    }
    let standing = methods_of_member(&fx, kind).await?;
    for refused in [change(5).await?, add(MEMBER, "SMS").await?] {
        refused.assert_refused_for(
            1..=900,
            "Too many notification methods added. Please try again later.",
        );
    }
    assert_eq!(methods_of_member(&fx, kind).await?, standing);
    add(MEMBER, "Call").await?.assert_ok();
    add(OWNER, "SMS").await?.assert_ok();

    fx.advance_ms(900_000);
    change(5).await?.assert_ok();
    Ok(())
}

/// Saving a method with the address it has sends another code to it, and waits as long as asking
/// for one does. A new address is sent its code at once.
#[tokio::test]
async fn the_address_a_method_has_waits_for_its_next_code() -> TestResult {
    let fx = Fixture::new()?;
    let kind = VerificationChannelKind::Sms;
    fx.store
        .insert_notification_channel(channel(kind, ROW, MEMBER));
    let save = |number: &str| {
        fx.put(&admin_method(MEMBER, "sms", ROW))
            .by_owner()
            .json(json!({ "value": number }))
            .send()
    };
    save("+15559990000").await?.assert_ok();
    let sent = methods_of_member(&fx, kind).await?;
    save("+15559990000").await?.assert_refused_for(
        60..=60,
        "Please wait 60 seconds before requesting another verification code.",
    );
    assert_eq!(methods_of_member(&fx, kind).await?, sent);
    save("+15559990001").await?.assert_ok();
    fx.advance_ms(60_000);
    save("+15559990001").await?.assert_ok();
    Ok(())
}

/// Each kind an administrator may write down, with a value that is no address of it, and why.
const NO_ADDRESSES: [(VerificationChannelKind, &str, &str, &str); 4] = [
    (
        VerificationChannelKind::Email,
        "Email",
        "nonsense",
        "Email nonsense is not in valid format.",
    ),
    (
        VerificationChannelKind::Sms,
        "SMS",
        "abc",
        "Phone is not in valid format: abc",
    ),
    (
        VerificationChannelKind::Call,
        "Call",
        "12 34",
        "Phone is not in valid format: 12 34",
    ),
    (
        VerificationChannelKind::WhatsApp,
        "WhatsApp",
        "name@example.com",
        "Phone is not in valid format: name@example.com",
    ),
];

/// A value that is no address of its kind is refused with Node's words, whether it is a new
/// method's or takes the place of another, and changes nothing (#17113).
#[tokio::test]
async fn a_value_that_is_no_address_is_refused() -> TestResult {
    let fx = Fixture::new()?;
    for (kind, label, value, refused) in NO_ADDRESSES {
        let mut standing = channel(kind, ROW, MEMBER);
        if kind == VerificationChannelKind::Email {
            standing.address = "pager@example.com".to_string();
        }
        standing.is_verified = true;
        fx.store.insert_notification_channel(standing.clone());
        for (value, refused) in [(value, refused), ("  ", "value is required.")] {
            fx.post(&admin_methods(MEMBER))
                .by_owner()
                .json(json!({ "methodType": label, "value": value }))
                .send()
                .await?
                .assert_error(StatusCode::BAD_REQUEST, refused);
            fx.put(&admin_method(MEMBER, label, ROW))
                .by_owner()
                .json(json!({ "value": value }))
                .send()
                .await?
                .assert_error(StatusCode::BAD_REQUEST, refused);
        }
        assert_eq!(methods_of_member(&fx, kind).await?, json!([standing]));
    }
    Ok(())
}

/// An address the person already has is refused, whether it is a new method's or takes the place
/// of another: the two could not be told apart in the list, which shows them masked (#17113). A
/// method may be given its own address again.
#[tokio::test]
async fn an_address_the_person_already_has_is_refused() -> TestResult {
    let fx = Fixture::new()?;
    let (one_number, other_number) = ("+14155550100", "+14155550123");
    for (kind, label, one, other, typed, seen) in [
        (
            VerificationChannelKind::Email,
            "Email",
            "pager@example.com",
            "night@example.com",
            " Pager@Example.com",
            "p\u{2022}\u{2022}\u{2022}@example.com",
        ),
        (
            VerificationChannelKind::Sms,
            "SMS",
            one_number,
            other_number,
            "+1 (415) 555-0100",
            "+1 \u{2022}\u{2022}\u{2022} \u{2022}\u{2022}\u{2022} 0100",
        ),
        (
            VerificationChannelKind::Call,
            "Call",
            one_number,
            other_number,
            one_number,
            "+1 \u{2022}\u{2022}\u{2022} \u{2022}\u{2022}\u{2022} 0100",
        ),
        (
            VerificationChannelKind::WhatsApp,
            "WhatsApp",
            one_number,
            other_number,
            one_number,
            "+1 \u{2022}\u{2022}\u{2022} \u{2022}\u{2022}\u{2022} 0100",
        ),
    ] {
        for (id, address) in [(ROW, one), (OTHER_ROW, other)] {
            let mut standing = channel(kind, id, MEMBER);
            standing.address = address.to_string();
            fx.store.insert_notification_channel(standing);
        }
        let standing = methods_of_member(&fx, kind).await?;
        assert_eq!(standing.as_array().map(Vec::len), Some(2), "{label}");

        fx.post(&admin_methods(MEMBER))
            .by_owner()
            .json(json!({ "methodType": label, "value": typed }))
            .send()
            .await?
            .assert_error(
                StatusCode::BAD_REQUEST,
                &format!(
                    "This user already has a {label} notification method that looks like {seen}."
                ),
            );
        fx.put(&admin_method(MEMBER, label, OTHER_ROW))
            .by_owner()
            .json(json!({ "value": typed }))
            .send()
            .await?
            .assert_error(
                StatusCode::BAD_REQUEST,
                &format!(
                    "This user already has another {label} notification method that looks like {seen}."
                ),
            );
        assert_eq!(methods_of_member(&fx, kind).await?, standing, "{label}");

        fx.put(&admin_method(MEMBER, label, ROW))
            .by_owner()
            .json(json!({ "value": one }))
            .send()
            .await?
            .assert_ok();
    }

    // The same address of somebody else is another method.
    let reply = fx
        .post(&admin_methods(OWNER))
        .by_owner()
        .json(json!({ "methodType": "SMS", "value": one_number }))
        .send()
        .await?;
    reply.assert_ok();
    Ok(())
}

/// The member's methods of `kind`, by id.
async fn methods_of_member(fx: &Fixture, kind: VerificationChannelKind) -> Res<Value> {
    let mut methods = fx
        .store
        .list_notification_channels_for_user(PROJECT, MEMBER)
        .await?;
    methods.retain(|method| method.kind == kind);
    methods.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(serde_json::to_value(methods)?)
}

/// A server whose license covers custom channels.
#[derive(Debug)]
struct CustomChannelsActive;

impl EnterpriseFeatures for CustomChannelsActive {
    fn is_feature_active(&self, feature: &str) -> bool {
        feature == "custom-notification-channels"
    }
}

/// An Enterprise server whose license leaves custom channels out.
#[derive(Debug)]
struct LicenseWithoutCustomChannels;

impl EnterpriseFeatures for LicenseWithoutCustomChannels {
    fn is_feature_active(&self, feature: &str) -> bool {
        feature == "help-and-support"
    }
}

/// Puts the custom channels the picker tests read in `fx`'s store: two on, one off.
fn insert_custom_channels(fx: &Fixture) {
    let custom = |id: &str, name: &str, enabled: bool| CustomNotificationChannelRecord {
        id: id.to_string(),
        name: name.to_string(),
        channel_type: "http".to_string(),
        enabled,
        page_everyone_by_default: name != "Pager",
    };
    fx.store.insert_custom_notification_channel(custom(
        "c1000000-0000-4000-8000-000000000001",
        "Pager",
        true,
    ));
    fx.store.insert_custom_notification_channel(custom(
        "c1000000-0000-4000-8000-000000000002",
        "Off",
        false,
    ));
    fx.store.insert_custom_notification_channel(custom(
        "c1000000-0000-4000-8000-000000000003",
        "Bridge",
        true,
    ));
}

/// The server's custom channels that are on, by name, for anybody signed
/// in - by ID, name and whether they page everyone, nothing else (Node's
/// `getChannelsThatAreOn`). A channel is the server's, not a project's.
#[tokio::test]
async fn the_custom_channels_anybody_may_pick_are_the_servers_that_are_on() -> TestResult {
    let fx = Fixture::build(CoreDomainConfig::default(), |state| {
        state.enterprise_features = Arc::new(CustomChannelsActive);
    })?;
    insert_custom_channels(&fx);

    for call in [
        fx.post("/api/custom-notification-channel/available")
            .by_member(),
        fx.post("/api/custom-notification-channel/available")
            .by_outsider(),
    ] {
        let reply = call.send().await?;
        reply.assert_ok();
        assert_eq!(
            reply.json,
            json!({ "channels": [
                {
                    "_id": "c1000000-0000-4000-8000-000000000003",
                    "name": "Bridge",
                    "pageEveryoneByDefault": true,
                },
                {
                    "_id": "c1000000-0000-4000-8000-000000000001",
                    "name": "Pager",
                    "pageEveryoneByDefault": false,
                },
            ] })
        );
    }
    let all = fx.store.list_custom_notification_channels().await?;
    assert_eq!(
        all.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
        ["Pager", "Off", "Bridge"]
    );
    Ok(())
}

/// None is offered while custom channels are not active - always on the Community Edition,
/// and on an Enterprise server whose license leaves them out: nothing reaches one then.
#[tokio::test]
async fn no_custom_channel_is_offered_while_custom_channels_are_not_active() -> TestResult {
    let fx = Fixture::new()?;
    insert_custom_channels(&fx);
    let reply = fx
        .post("/api/custom-notification-channel/available")
        .by_member()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({ "channels": [] }));
    Ok(())
}

/// A person sends a custom channel's test to themselves (Node's
/// `TestSendAccess.assertMaySendTestToSelf`): anybody signed in, with a credential that may
/// write, naming the channel and a project they are a member of - not only the project's
/// Owners and Admins. An API key sends none, and a project they are not in is refused like
/// another project's data (`assertSenderIsMemberOf`).
#[tokio::test]
async fn testing_a_custom_channel_takes_a_person_a_channel_and_a_project_of_theirs() -> TestResult {
    let fx = Fixture::build(CoreDomainConfig::default(), |state| {
        state.enterprise_features = Arc::new(CustomChannelsActive);
    })?;
    let uri = "/api/custom-notification-channel/test";
    let channel = "0c000000-0000-4000-8000-0000000000c1";
    fx.post(uri)
        .with_api_key()
        .json(json!({ "customNotificationChannelId": channel, "projectId": PROJECT }))
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "A logged-in user session is required.",
        );
    for body in [json!({}), json!({ "customNotificationChannelId": "c1" })] {
        fx.post(uri)
            .by_member()
            .json(body)
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, "Choose a custom channel to test.");
    }
    for body in [
        json!({ "customNotificationChannelId": channel }),
        json!({ "customNotificationChannelId": channel, "projectId": OTHER_PROJECT }),
    ] {
        fx.post(uri)
            .by_member()
            .json(body)
            .send()
            .await?
            .assert_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "You are not authorized to access this project's data.",
            );
    }
    // A member who is neither Owner nor Admin: their test is sent (to nowhere, here).
    let reply = fx
        .post(uri)
        .by_member()
        .json(json!({ "customNotificationChannelId": channel, "projectId": PROJECT }))
        .send()
        .await?;
    assert_eq!(
        reply.json,
        json!({ "ok": true, "responseStatusCode": null, "statusMessage": "" })
    );

    let instance = "/api/custom-notification-channel/instance/test";
    fx.post(instance)
        .by_owner()
        .json(json!({}))
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Unauthorized: Only master admins can perform this action.",
        );
    for (body, target) in [
        (
            json!({ "url": "https://hooks.test/x", "channelId": "c2" }),
            "https://hooks.test/x",
        ),
        (json!({ "channelId": "c2" }), "c2"),
        (json!({}), "default"),
    ] {
        let reply = fx.post(instance).by_master().json(body).send().await?;
        assert_eq!(
            reply.json,
            json!({ "ok": true, "scope": "instance", "target": target })
        );
    }
    Ok(())
}

/// Trying a custom channel is an Enterprise feature too: without a license that includes custom
/// channels, a person's test and the master admin's are refused with a 402 in the edition's own
/// words - that it is an Enterprise Edition feature on the Community Edition, that it needs a
/// license on an Enterprise server - once who is asking is settled (Node's
/// `CustomChannelEdition.assertAvailable`).
#[tokio::test]
async fn testing_a_custom_channel_is_refused_in_the_editions_words_without_a_license() -> TestResult
{
    let person = "/api/custom-notification-channel/test";
    let instance = "/api/custom-notification-channel/instance/test";
    let community = Fixture::new()?;
    let unlicensed = Fixture::build(CoreDomainConfig::default(), |state| {
        state.enterprise_features = Arc::new(LicenseWithoutCustomChannels);
    })?;
    for (fx, refusal) in [
        (&community, COMMUNITY_EDITION_MESSAGE),
        (&unlicensed, LICENSE_REQUIRED_MESSAGE),
    ] {
        fx.post(person)
            .by_owner()
            .json(json!({ "customNotificationChannelId": "c1", "projectId": PROJECT }))
            .send()
            .await?
            .assert_error(StatusCode::PAYMENT_REQUIRED, refusal);
        // Before the channel is even named.
        fx.post(person)
            .by_owner()
            .json(json!({}))
            .send()
            .await?
            .assert_error(StatusCode::PAYMENT_REQUIRED, refusal);
        fx.post(instance)
            .by_master()
            .json(json!({ "customNotificationChannelId": "c2" }))
            .send()
            .await?
            .assert_error(StatusCode::PAYMENT_REQUIRED, refusal);
        // Who is asking is settled first: a person, not a key.
        fx.post(person)
            .with_api_key()
            .json(json!({ "customNotificationChannelId": "c1" }))
            .send()
            .await?
            .assert_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "A logged-in user session is required.",
            );
        fx.post(instance)
            .by_owner()
            .json(json!({ "channelId": "c2" }))
            .send()
            .await?
            .assert_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Unauthorized: Only master admins can perform this action.",
            );
    }
    Ok(())
}

/// A project's key, as the app's table routes make one: kept as the keyed
/// hash of a secret this test never shows.
async fn a_key_of_the_project(fx: &Fixture) -> Res<ApiKeyRecord> {
    let key = ApiKeyRecord {
        id: API_KEY.to_string(),
        project_id: PROJECT.to_string(),
        name: "Deploys".to_string(),
        key_hash: ou_domain_core::api_key_hash(
            &["first", "secret"].join("-"),
            &fx.state.config.encryption_secret,
        ),
        api_key_hint: "cret".to_string(),
        expires_at_ms: Some(1_800_000_000_000),
    };
    fx.store.upsert_api_key(key.clone()).await?;
    Ok(key)
}

/// A key made over hands out its new secret once, never cached, and keeps
/// it only as a keyed hash with its last four characters as the hint:
/// Node's `HashedApiKey.hash`, so Node finds the key a request presents.
/// Making a key is not answered here: it is BaseAPI's create, which the
/// app's table routes answer, as Node's do.
#[tokio::test]
async fn a_key_made_over_is_shown_once_and_stored_only_as_a_hash() -> TestResult {
    let fx = Fixture::new()?;
    let before = a_key_of_the_project(&fx).await?;
    let reset = fx
        .post(&format!("/api/api-key/{API_KEY}/reset-key"))
        .by_owner()
        .send()
        .await?;
    reset.assert_ok();
    assert_eq!(reset.header("cache-control"), Some("no-store"));
    let rotated = reset.json["apiKey"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert_eq!(reset.json["apiKeyHint"], rotated[rotated.len() - 4..]);
    let after = fx
        .store
        .get_api_key(API_KEY)
        .await?
        .ok_or("the key is gone")?;
    assert_ne!(after.key_hash, before.key_hash);
    assert!(!after.key_hash.contains(&rotated));
    assert_eq!(
        after.key_hash,
        ou_domain_core::api_key_hash(&rotated, &fx.state.config.encryption_secret)
    );
    assert_eq!(after.api_key_hint, rotated[rotated.len() - 4..]);
    assert_eq!(
        (after.name.as_str(), after.expires_at_ms),
        ("Deploys", Some(1_800_000_000_000))
    );

    let create = fx
        .post("/api/api-key")
        .by_owner()
        .json(json!({ "name": "Deploys" }))
        .send()
        .await?;
    assert_eq!(create.status, StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn making_a_key_over_takes_permission_and_a_key_of_the_project() -> TestResult {
    let fx = Fixture::new()?;
    let key = a_key_of_the_project(&fx).await?;
    // Leave to make keys is not leave to make them over.
    grant(&fx.resolver, MEMBER, PROJECT, &["CreateProjectApiKey"]);
    fx.post(&format!("/api/api-key/{API_KEY}/reset-key"))
        .by_member()
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "You do not have permission to reset project API keys.",
        );

    // A key of another project is not this project's to make over.
    fx.store.insert_api_key(ApiKeyRecord {
        project_id: OTHER_PROJECT.to_string(),
        ..key
    });
    fx.post(&format!("/api/api-key/{API_KEY}/reset-key"))
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::NOT_FOUND, "API key not found.");
    fx.post("/api/api-key/nope/reset-key")
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Invalid API key ID.");
    Ok(())
}

const PAYMENTS: &str = "6d000000-0000-4000-8000-0000000000c1";
const SEARCH: &str = "6d000000-0000-4000-8000-0000000000c2";

/// The refusal of a reset of the key `Deploys` to someone who could not give it `title`.
fn take_refused(title: &str) -> String {
    format!(
        "You can't reset the API key \"Deploys\": it has {title}, and your own access doesn't include that permission at the same or a broader scope. Resetting a key hands you everything it can do, so ask someone who has all of its permissions, such as a Project Owner, to reset it."
    )
}

/// Resetting a key answers its new value to whoever reset it, and with the value everything
/// the key may do: it goes only to someone who could give the key each permission it allows,
/// at its labels (Node's `ApiKeyResetHeldToItsPermissions`). Whoever may not keeps the key's
/// old value working, and is told which permission they lack.
#[tokio::test]
async fn a_key_is_reset_only_by_someone_who_could_give_it_all_it_holds() -> TestResult {
    let fx = Fixture::new()?;
    let before = a_key_of_the_project(&fx).await?;
    fx.store
        .insert_api_key_allow(API_KEY, PROJECT, "ProjectOwner", &[]);
    let reset = format!("/api/api-key/{API_KEY}/reset-key");

    // A Project Admin may not reset the Project Owner key: it would hand them Project Owner.
    fx.make_member_rows(vec![UserPermission::allow("ProjectAdmin")]);
    fx.post(&reset).by_member().send().await?.assert_error(
        StatusCode::UNPROCESSABLE_ENTITY,
        &take_refused("Project Owner"),
    );
    // Nor Edit API Key alone.
    fx.make_member_rows(vec![UserPermission::allow("EditProjectApiKey")]);
    fx.post(&reset).by_member().send().await?.assert_error(
        StatusCode::UNPROCESSABLE_ENTITY,
        &take_refused("Project Owner"),
    );
    let unchanged = fx
        .store
        .get_api_key(API_KEY)
        .await?
        .ok_or("the key is gone")?;
    assert_eq!(unchanged.key_hash, before.key_hash);

    // A Project Owner resets any key, and gets its new value.
    fx.post(&reset).by_owner().send().await?.assert_ok();
    Ok(())
}

#[tokio::test]
async fn a_key_is_reset_by_whoever_holds_each_of_its_permissions_at_its_labels() -> TestResult {
    let fx = Fixture::new()?;
    a_key_of_the_project(&fx).await?;
    fx.store
        .insert_api_key_allow(API_KEY, PROJECT, "MonitorViewer", &[PAYMENTS]);
    fx.store
        .insert_api_key_allow(API_KEY, PROJECT, "ReadProjectIncident", &[]);
    let reset = format!("/api/api-key/{API_KEY}/reset-key");
    let label_scoped = |permission: &str, labels: &[&str]| UserPermission {
        scope: Some(ou_db_pg::PermissionScope::Labels),
        ..UserPermission::allow(permission).with_labels(labels.iter().copied())
    };

    // Holding the monitors on another label only is holding less than the key.
    fx.make_member_rows(vec![
        UserPermission::allow("EditProjectApiKey"),
        UserPermission::allow("ReadProjectIncident"),
        label_scoped("MonitorViewer", &[SEARCH]),
    ]);
    fx.post(&reset).by_member().send().await?.assert_error(
        StatusCode::UNPROCESSABLE_ENTITY,
        &take_refused("Monitor Viewer"),
    );
    // Holding every permission the key allows, at its labels, resets it: its blocks ask
    // nothing.
    fx.make_member_rows(vec![
        UserPermission::allow("EditProjectApiKey"),
        UserPermission::allow("ReadProjectIncident"),
        label_scoped("MonitorViewer", &[PAYMENTS, SEARCH]),
    ]);
    let reset_by_holder = fx.post(&reset).by_member().send().await?;
    reset_by_holder.assert_ok();
    assert!(reset_by_holder.json["apiKey"].as_str().is_some());
    Ok(())
}

#[tokio::test]
async fn a_key_that_allows_nothing_is_reset_by_anyone_who_may_change_keys() -> TestResult {
    let fx = Fixture::new()?;
    a_key_of_the_project(&fx).await?;
    fx.make_member_rows(vec![UserPermission::allow("EditProjectApiKey")]);
    fx.post(&format!("/api/api-key/{API_KEY}/reset-key"))
        .by_member()
        .send()
        .await?
        .assert_ok();
    Ok(())
}

/// A key is in no team, so a block does not follow whoever takes it: a key that does what a block
/// keeps somebody from is not theirs to reset, a Project Owner's neither. A block on what the key
/// does not do keeps it from nobody.
#[tokio::test]
async fn a_key_that_does_what_somebody_is_blocked_from_is_not_theirs_to_reset() -> TestResult {
    let fx = Fixture::new()?;
    let before = a_key_of_the_project(&fx).await?;
    fx.store
        .insert_api_key_allow(API_KEY, PROJECT, "ProjectMember", &[PAYMENTS]);
    let reset = format!("/api/api-key/{API_KEY}/reset-key");
    let member = |block: UserPermission| {
        vec![
            UserPermission::allow("ProjectMember"),
            UserPermission::allow("EditProjectApiKey"),
            block,
        ]
    };
    let owner = |block: UserPermission| vec![UserPermission::allow("ProjectOwner"), block];
    let incidents = || UserPermission::block("ReadProjectIncident");
    let refused = format!(
        "{} A block on Read Incident takes part of Project Member away from you.",
        take_refused("Project Member")
    );
    // A Project Owner is not sent to ask one: they take the block off, and learn whose it is.
    let refused_to_an_owner = "You can't reset the API key \"Deploys\": it has Project Member, and your own access doesn't include that permission at the same or a broader scope. Resetting a key hands you everything it can do. The \"Support\" team's block on Read Incident takes part of Project Member away from you. You are a Project Owner, so you can take that block off first.";
    for (rows, refused) in [
        (member(incidents()), refused.as_str()),
        (
            member(incidents().with_labels([PAYMENTS])),
            refused.as_str(),
        ),
        (
            owner(incidents().with_team(Uuid::new_v4().to_string(), Some("Support"))),
            refused_to_an_owner,
        ),
    ] {
        fx.make_member_rows(rows);
        fx.post(&reset)
            .by_member()
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, refused);
    }
    let unchanged = fx
        .store
        .get_api_key(API_KEY)
        .await?
        .ok_or("the key is gone")?;
    assert_eq!(unchanged.key_hash, before.key_hash);

    for rows in [
        member(incidents().with_labels([SEARCH])),
        member(UserPermission::block("DeleteProject")),
        owner(UserPermission::block("DeleteProject")),
    ] {
        fx.make_member_rows(rows);
        fx.post(&reset).by_member().send().await?.assert_ok();
    }
    Ok(())
}

/// A key that resets itself holds all it takes, its own blocks included: they take nothing from
/// what the same key holds afterwards.
#[tokio::test]
async fn a_key_with_a_block_of_its_own_makes_itself_over() -> TestResult {
    const SECRET: &str = "6d000000-0000-4000-8000-0000000000d1";
    let fx = Fixture::new()?;
    a_key_of_the_project(&fx).await?;
    let holds = |permissions: &[&str]| UserTenantAccessPermission {
        permissions: permissions
            .iter()
            .map(|permission| UserPermission::allow(*permission))
            .chain([UserPermission::block("ReadProjectIncident").with_labels([PAYMENTS])])
            .collect(),
        is_sso_sign_in_awaited: false,
    };
    let allows = ["ProjectMember", "EditProjectApiKey", "ReadProjectIncident"];
    for permission in allows {
        fx.store
            .insert_api_key_allow(API_KEY, PROJECT, permission, &[]);
    }
    let sign_in = |key: &str| -> TestResult {
        let holds = holds(&allows);
        fx.resolver.add_project_api_key(
            Uuid::parse_str(SECRET)?,
            PROJECT,
            key,
            "Deploys",
            holds,
            false,
        );
        Ok(())
    };
    let reset = format!("/api/api-key/{API_KEY}/reset-key");

    // Another key with the same permissions and block may not take it.
    sign_in(API_KEY_ID)?;
    let refused = fx.post(&reset).header("apikey", SECRET).send().await?;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    sign_in(API_KEY)?;
    fx.post(&reset)
        .header("apikey", SECRET)
        .send()
        .await?
        .assert_ok();
    Ok(())
}

/// A chat waiting to be linked, with a code of `token`.
fn telegram(id: &str, user: &str, token: &str) -> TelegramChannelRecord {
    TelegramChannelRecord {
        id: id.to_string(),
        project_id: PROJECT.to_string(),
        user_id: user.to_string(),
        chat_id: String::new(),
        verification_token: token.to_string(),
        is_verified: false,
    }
}

/// The owner has left the project their methods are in.
fn owner_leaves(fx: &Fixture) {
    let mut left = membership(OWNER_MEMBERSHIP, OWNERS_TEAM, OWNER, "owner@acme.test");
    left.has_accepted_invitation = false;
    fx.store.insert_team_member(left);
}

async fn telegram_token(fx: &Fixture) -> Res<String> {
    let row = fx.store.get_telegram_channel(ROW).await?;
    Ok(row.ok_or("the row is gone")?.verification_token)
}

const MINUTE_MS: i64 = 60_000;

#[tokio::test]
async fn telegram_verification_info_is_for_the_rows_owner() -> TestResult {
    let fx = Fixture::new()?;
    let token = mint_telegram_verification_token(fx.now_ms() - 14 * MINUTE_MS);
    fx.store
        .insert_telegram_channel(telegram(ROW, OWNER, &token));
    fx.store
        .insert_telegram_channel(telegram(OTHER_ROW, MEMBER, &token));
    let info = |id: &str| {
        fx.post("/api/user-telegram/verification-info")
            .by_owner()
            .json(json!({ "itemId": id }))
            .send()
    };

    let reply = info(ROW).await?;
    reply.assert_ok();
    assert_eq!(reply.json["isVerified"], false);
    assert_eq!(reply.json["verificationCode"], token);
    assert_eq!(reply.json["telegramBotUsername"], "OneUptimeTestBot");
    assert_eq!(
        reply.json["deepLinkUrl"],
        format!("https://t.me/OneUptimeTestBot?start={token}")
    );
    assert_eq!(reply.json["startCommand"], format!("/start {token}"));
    // The dialog asks every few seconds whether the chat is linked: the code it shows stays.
    assert_eq!(info(ROW).await?.json["verificationCode"], token);
    for id in [OTHER_ROW, "5e000000-0000-4000-8000-0000000000ff", "nope"] {
        info(id)
            .await?
            .assert_error(StatusCode::BAD_REQUEST, CHANNEL_NOT_FOUND_MESSAGE);
    }
    fx.post("/api/user-telegram/verification-info")
        .by_owner()
        .json(json!({}))
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, CHANNEL_NO_ITEM_MESSAGE);
    Ok(())
}

/// A code is good for fifteen minutes, and one of an older release says no time at all: the bot
/// would take neither, so whoever opens the dialog is shown one it takes.
#[tokio::test]
async fn a_telegram_code_the_bot_no_longer_takes_is_replaced_when_it_is_shown() -> TestResult {
    let fx = Fixture::new()?;
    let expired = mint_telegram_verification_token(fx.now_ms() - 15 * MINUTE_MS);
    let from_the_future = mint_telegram_verification_token(fx.now_ms() + 5 * MINUTE_MS);
    for token in ["482913", expired.as_str(), from_the_future.as_str()] {
        fx.store
            .insert_telegram_channel(telegram(ROW, OWNER, token));
        // Somebody's read-only AI client writes no code, not even this one.
        let refused = fx
            .post("/api/user-telegram/verification-info")
            .through_read_only_mcp()
            .json(json!({ "itemId": ROW }))
            .send()
            .await?;
        assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(telegram_token(&fx).await?, token);

        let reply = fx
            .post("/api/user-telegram/verification-info")
            .by_owner()
            .json(json!({ "itemId": ROW }))
            .send()
            .await?;
        reply.assert_ok();
        let shown = reply.json["verificationCode"].as_str().unwrap_or_default();
        assert_ne!(shown, token);
        assert_eq!(telegram_token_issued_at_ms(shown), Some(fx.now_ms()));
        assert_eq!(telegram_token(&fx).await?, shown);
    }
    Ok(())
}

/// Once a chat is linked its row holds no code anybody could use, and shows none.
#[tokio::test]
async fn a_linked_telegram_chat_shows_no_code() -> TestResult {
    let fx = Fixture::new()?;
    let token = mint_telegram_verification_token(fx.now_ms());
    fx.store.insert_telegram_channel(TelegramChannelRecord {
        chat_id: "424242".to_string(),
        is_verified: true,
        ..telegram(ROW, OWNER, &token)
    });
    let ask = |uri: &str| {
        fx.post(uri)
            .by_owner()
            .json(json!({ "itemId": ROW }))
            .send()
    };
    let reply = ask("/api/user-telegram/verification-info").await?;
    reply.assert_ok();
    assert_eq!(reply.json["isVerified"], true);
    for field in ["verificationCode", "deepLinkUrl", "startCommand"] {
        assert_eq!(reply.json[field], "", "{field}");
    }
    ask("/api/user-telegram/resend-verification-code")
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "This notification method is already verified. You can close this dialog.",
        );
    assert_eq!(telegram_token(&fx).await?, token);
    Ok(())
}

/// Until the server has a bot there is nothing to send a code to.
#[tokio::test]
async fn without_a_bot_a_telegram_chat_cannot_be_linked() -> TestResult {
    let fx = Fixture::new()?;
    let token = mint_telegram_verification_token(fx.now_ms());
    fx.store
        .insert_telegram_channel(telegram(ROW, OWNER, &token));
    for name in [None, Some("  ".to_string())] {
        let mut settings = fx.store.get_global_config().await?;
        settings.telegram_bot_username = name;
        fx.store.insert_global_config(settings);
        fx.post("/api/user-telegram/verification-info")
            .by_owner()
            .json(json!({ "itemId": ROW }))
            .send()
            .await?
            .assert_error(
                StatusCode::BAD_REQUEST,
                "Telegram bot is not configured. Please contact your OneUptime administrator.",
            );
    }
    Ok(())
}

#[tokio::test]
async fn a_telegram_resend_rotates_the_token() -> TestResult {
    let fx = Fixture::new()?;
    let first = mint_telegram_verification_token(fx.now_ms() - MINUTE_MS);
    fx.store
        .insert_telegram_channel(telegram(ROW, OWNER, &first));
    let resend = |body: Value| {
        fx.post("/api/user-telegram/resend-verification-code")
            .by_owner()
            .json(body)
            .send()
    };
    let reply = resend(json!({ "itemId": ROW })).await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({}));
    let rotated = telegram_token(&fx).await?;
    assert_ne!(rotated, first);
    assert_eq!(telegram_token_issued_at_ms(&rotated), Some(fx.now_ms()));

    // The next one waits a minute, so that a code somebody is just sending is not taken away.
    fx.advance_ms(20_000);
    resend(json!({ "itemId": ROW })).await?.assert_refused_for(
        40..=40,
        "Please wait 40 seconds before rotating the Telegram verification code.",
    );
    assert_eq!(telegram_token(&fx).await?, rotated);

    for (body, message) in [
        (json!({ "itemId": OTHER_ROW }), CHANNEL_NOT_FOUND_MESSAGE),
        (json!({ "itemId": "nope" }), CHANNEL_NOT_FOUND_MESSAGE),
        (json!({}), CHANNEL_NO_ITEM_MESSAGE),
    ] {
        resend(body)
            .await?
            .assert_error(StatusCode::BAD_REQUEST, message);
    }
    fx.advance_ms(40_000);
    let refused = fx
        .post("/api/user-telegram/resend-verification-code")
        .through_read_only_mcp()
        .json(json!({ "itemId": ROW }))
        .send()
        .await?;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(telegram_token(&fx).await?, rotated);
    Ok(())
}

/// A Telegram row of a project its owner has left is answered like a
/// missing one, for the info and the resend alike, and whether or not its
/// chat was ever linked.
#[tokio::test]
async fn a_former_members_telegram_row_is_answered_like_a_missing_one() -> TestResult {
    let fx = Fixture::new()?;
    owner_leaves(&fx);
    for is_verified in [false, true] {
        fx.store.insert_telegram_channel(TelegramChannelRecord {
            is_verified,
            ..telegram(ROW, OWNER, "482913")
        });
        for uri in [
            "/api/user-telegram/verification-info",
            "/api/user-telegram/resend-verification-code",
        ] {
            fx.post(uri)
                .by_owner()
                .json(json!({ "itemId": ROW }))
                .send()
                .await?
                .assert_error(StatusCode::BAD_REQUEST, CHANNEL_NOT_FOUND_MESSAGE);
        }
    }
    Ok(())
}

/// The routes a test is sent through, and what each says once it was.
const TEST_ROUTES: [(&str, &str, &str); 4] = [
    (
        "slack",
        "/api/user-slack/test",
        "Test message sent. Check your Slack direct messages.",
    ),
    (
        "microsoft-teams",
        "/api/user-microsoft-teams/test",
        "Test message sent. Check your Microsoft Teams chats.",
    ),
    (
        "mattermost",
        "/api/user-mattermost/test",
        "Test message sent. Check your Mattermost direct messages.",
    ),
    (
        "webhook",
        "/api/user-webhook/test",
        "Test webhook dispatched. Check the Webhook Logs and your endpoint for the delivered request.",
    ),
];

const NO_METHOD_TO_TEST: &str =
    "The request did not say which notification method to test. Reload the page and try again.";

fn testable(kind: &str, id: &str) -> TestableChannelRecord {
    TestableChannelRecord {
        id: id.to_string(),
        kind: kind.to_string(),
        project_id: PROJECT.to_string(),
        user_id: OWNER.to_string(),
        target: format!("{kind}-target"),
        is_verified: true,
        secret: None,
    }
}

/// What the endpoint, or the chat tool, is sent and says back is tested with one in
/// `notification_method_tests_pg.rs`.
#[tokio::test]
async fn a_test_message_goes_only_to_the_callers_own_channel_of_that_kind() -> TestResult {
    let fx = Fixture::new()?;
    for (kind, uri, sent) in TEST_ROUTES {
        fx.store.insert_testable_channel(testable(kind, ROW));
        let reply = fx
            .post(uri)
            .by_owner()
            .json(json!({ "itemId": ROW }))
            .send()
            .await?;
        reply.assert_ok();
        assert_eq!(reply.json["ok"], true, "{kind}");
        assert_eq!(reply.json["statusMessage"], sent);

        fx.post(uri)
            .by_member()
            .json(json!({ "itemId": ROW }))
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, CHANNEL_NOT_FOUND_MESSAGE);
        for body in [json!({}), json!({ "itemId": " " }), json!({ "itemId": 7 })] {
            fx.post(uri)
                .by_owner()
                .json(body)
                .send()
                .await?
                .assert_error(StatusCode::BAD_REQUEST, NO_METHOD_TO_TEST);
        }
        // An AI client that was only given leave to read sends nothing, and an API key is no
        // person to send it to.
        let refused = fx
            .post(uri)
            .through_read_only_mcp()
            .json(json!({ "itemId": ROW }))
            .send()
            .await?;
        assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{kind}");
        fx.post(uri)
            .with_api_key()
            .json(json!({ "itemId": ROW }))
            .send()
            .await?
            .assert_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "A logged-in user session is required.",
            );
    }
    // A Slack row is not a webhook row.
    fx.store
        .insert_testable_channel(testable("slack", OTHER_ROW));
    for (uri, id) in [
        ("/api/user-webhook/test", OTHER_ROW),
        ("/api/user-slack/test", "nope"),
    ] {
        fx.post(uri)
            .by_owner()
            .json(json!({ "itemId": id }))
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, CHANNEL_NOT_FOUND_MESSAGE);
    }

    owner_leaves(&fx);
    for (_, uri, _) in TEST_ROUTES {
        fx.post(uri)
            .by_owner()
            .json(json!({ "itemId": ROW }))
            .send()
            .await?
            .assert_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "You are not authorized to access this project's data.",
            );
    }
    Ok(())
}

/// An account nobody proved is theirs may be somebody else's: nothing is sent to it.
#[tokio::test]
async fn a_chat_account_that_is_not_proved_gets_no_test() -> TestResult {
    let fx = Fixture::new()?;
    for (kind, uri, name) in [
        ("slack", "/api/user-slack/test", "Slack"),
        (
            "microsoft-teams",
            "/api/user-microsoft-teams/test",
            "Microsoft Teams",
        ),
        ("mattermost", "/api/user-mattermost/test", "Mattermost"),
    ] {
        for record in [
            TestableChannelRecord {
                is_verified: false,
                ..testable(kind, ROW)
            },
            TestableChannelRecord {
                target: String::new(),
                ..testable(kind, ROW)
            },
        ] {
            fx.store.insert_testable_channel(record);
            fx.post(uri)
                .by_owner()
                .json(json!({ "itemId": ROW }))
                .send()
                .await?
                .assert_error(
                    StatusCode::BAD_REQUEST,
                    &format!(
                        "This {name} account is not verified. Please remove it and add it again."
                    ),
                );
        }
    }
    Ok(())
}

/// An administrator's list never hands out the row: no address, no code
/// digest - only Node's masked identifier (the first character and the
/// domain of an address; the country code and last four digits of a
/// number). The incoming-call number is not a notification method.
#[tokio::test]
async fn an_administrators_list_shows_masked_identifiers_only() -> TestResult {
    let fx = Fixture::new()?;
    let methods = [
        (
            "5e000000-0000-4000-8000-0000000000a1",
            VerificationChannelKind::Email,
            " milo@acme.test ",
        ),
        (
            "5e000000-0000-4000-8000-0000000000a2",
            VerificationChannelKind::Email,
            "@milo",
        ),
        (
            "5e000000-0000-4000-8000-0000000000a3",
            VerificationChannelKind::Email,
            "milo",
        ),
        (
            "5e000000-0000-4000-8000-0000000000a4",
            VerificationChannelKind::Sms,
            "+44 (20) 7946-0958",
        ),
        (
            "5e000000-0000-4000-8000-0000000000a5",
            VerificationChannelKind::Call,
            "555-123-0100",
        ),
        (
            "5e000000-0000-4000-8000-0000000000a6",
            VerificationChannelKind::WhatsApp,
            "x1234",
        ),
        (
            "5e000000-0000-4000-8000-0000000000a7",
            VerificationChannelKind::Sms,
            "  ",
        ),
        (
            "5e000000-0000-4000-8000-0000000000a8",
            VerificationChannelKind::IncomingCallNumber,
            "+15551230100",
        ),
    ];
    for (id, kind, address) in methods {
        let mut method = live_row(&fx, kind, id, MEMBER, CODE);
        method.address = address.to_string();
        method.is_verified = kind == VerificationChannelKind::Call;
        fx.store.insert_notification_channel(method);
    }
    fx.store.insert_notification_channel(live_row(
        &fx,
        VerificationChannelKind::Sms,
        ROW,
        OWNER,
        CODE,
    ));

    let reply = fx.get(&admin_methods(MEMBER)).by_owner().send().await?;
    reply.assert_ok();
    assert_eq!(reply.json["userId"], MEMBER);
    let mut listed = reply.json["methods"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    listed.sort_by_key(|m| m["methodId"].as_str().unwrap_or_default().to_string());
    let view = |id: &str, kind: &str, masked: &str, verified: bool| {
        json!({
            "methodId": id,
            "methodType": kind,
            "maskedIdentifier": masked,
            "isVerified": verified,
            "isAddedByAdmin": false,
            "isUsableUnverified": false,
            "isAdminAddable": true,
        })
    };
    assert_eq!(
        listed,
        vec![
            view(
                "5e000000-0000-4000-8000-0000000000a1",
                "Email",
                "m\u{2022}\u{2022}\u{2022}@acme.test",
                false
            ),
            view(
                "5e000000-0000-4000-8000-0000000000a2",
                "Email",
                "@mi\u{2022}\u{2022}\u{2022}",
                false
            ),
            view(
                "5e000000-0000-4000-8000-0000000000a3",
                "Email",
                "mi\u{2022}\u{2022}\u{2022}",
                false
            ),
            view(
                "5e000000-0000-4000-8000-0000000000a4",
                "SMS",
                "+44 \u{2022}\u{2022}\u{2022} \u{2022}\u{2022}\u{2022} 0958",
                false
            ),
            view(
                "5e000000-0000-4000-8000-0000000000a5",
                "Call",
                "\u{2022}\u{2022}\u{2022} \u{2022}\u{2022}\u{2022} 0100",
                true
            ),
            view(
                "5e000000-0000-4000-8000-0000000000a6",
                "WhatsApp",
                "\u{2022}\u{2022}\u{2022}",
                false
            ),
            view(
                "5e000000-0000-4000-8000-0000000000a7",
                "SMS",
                "\u{2022}\u{2022}\u{2022}",
                false
            ),
        ]
    );
    assert!(!reply.json.to_string().contains("verificationCodeDigest"));
    Ok(())
}

/// Changing a method's address unverifies it and replaces its code: a code
/// sent to the old address cannot prove the new one.
#[tokio::test]
async fn a_new_address_cannot_be_verified_with_the_old_addresses_code() -> TestResult {
    let fx = Fixture::new()?;
    let kind = VerificationChannelKind::Sms;
    let mut verified = live_row(&fx, kind, ROW, MEMBER, CODE);
    verified.is_verified = true;
    fx.store.insert_notification_channel(verified);
    fx.store
        .insert_notification_channel(live_row(&fx, kind, OTHER_ROW, MEMBER, CODE));

    for (id, end) in [(ROW, "0000"), (OTHER_ROW, "0001")] {
        let reply = fx
            .put(&admin_method(MEMBER, "sms", id))
            .by_owner()
            .json(json!({ "value": format!(" +1555999{end} ") }))
            .send()
            .await?;
        reply.assert_ok();
        assert_eq!(
            reply.json,
            json!({
                "methodId": id,
                "methodType": "SMS",
                "maskedIdentifier": format!("+1 \u{2022}\u{2022}\u{2022} \u{2022}\u{2022}\u{2022} {end}"),
                "isVerified": false,
                "isAddedByAdmin": true,
                "isUsableUnverified": false,
                "isAdminAddable": true,
            })
        );
        assert!(!reply.json.to_string().contains(&format!("+1555999{end}")));
        let changed = row(&fx, kind, id).await?;
        assert!(!changed.is_verified);
        assert_eq!(changed.verification_code_sent_at_ms, Some(fx.now_ms()));
        assert_ne!(
            changed.verification_code_digest,
            live_row(&fx, kind, id, MEMBER, CODE).verification_code_digest
        );

        fx.post("/api/user-sms/verify")
            .by_member()
            .json(json!({ "itemId": id, "code": CODE }))
            .send()
            .await?
            .assert_error(
                StatusCode::BAD_REQUEST,
                ou_domain_core::users::CHANNEL_INCORRECT_CODE_MESSAGE,
            );
    }
    Ok(())
}

/// A verified Telegram row has nothing left to verify: Node refuses the
/// resend (alreadyVerified) rather than rotate a token nobody needs.
#[tokio::test]
async fn a_verified_telegram_row_is_not_given_a_new_token() -> TestResult {
    let fx = Fixture::new()?;
    let mut verified = telegram(ROW, OWNER, "first-token");
    verified.is_verified = true;
    fx.store.insert_telegram_channel(verified);
    fx.post("/api/user-telegram/resend-verification-code")
        .by_owner()
        .json(json!({ "itemId": ROW }))
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            ou_domain_core::users::CHANNEL_ALREADY_VERIFIED_MESSAGE,
        );
    let kept = fx.store.get_telegram_channel(ROW).await?.ok_or("gone")?;
    assert_eq!(kept.verification_token, "first-token");
    Ok(())
}

/// Rotating a Telegram token waits the same sixty seconds a resend does
/// (Node's TelegramVerificationToken.getResendRetryAfterSeconds); a token
/// issued in the future counts as expired and may be replaced at once.
#[tokio::test]
async fn a_telegram_token_is_rotated_at_most_once_a_minute() -> TestResult {
    let fx = Fixture::new()?;
    fx.store
        .insert_telegram_channel(telegram(ROW, OWNER, "first-token"));
    let rotate = || {
        fx.post("/api/user-telegram/resend-verification-code")
            .by_owner()
            .json(json!({ "itemId": ROW }))
            .send()
    };
    rotate().await?.assert_ok();
    let token = fx
        .store
        .get_telegram_channel(ROW)
        .await?
        .ok_or("gone")?
        .verification_token;

    fx.advance_ms(45_000);
    rotate().await?.assert_refused_for(
        15..=15,
        "Please wait 15 seconds before rotating the Telegram verification code.",
    );
    let kept = fx.store.get_telegram_channel(ROW).await?.ok_or("gone")?;
    assert_eq!(kept.verification_token, token);

    fx.advance_ms(15_000);
    rotate().await?.assert_ok();

    let mut skewed = telegram(ROW, OWNER, "first-token");
    skewed.verification_token = mint_telegram_verification_token(fx.now_ms() + 10_000);
    fx.store.insert_telegram_channel(skewed);
    rotate().await?.assert_ok();
    Ok(())
}
