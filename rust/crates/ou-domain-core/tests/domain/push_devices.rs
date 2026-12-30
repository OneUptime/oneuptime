//! A person's push devices, as the mobile app and the Dashboard's service worker register,
//! renew, set, test and unregister them, answer by answer as Node's `UserPushAPI` gives them.

use crate::support::*;
use axum::http::StatusCode;
use ou_domain_core::{PushDeviceRecord, TeamMemberRecord, TeamRecord};
use serde_json::{json, Value};

const PHONE: &str = "6d000000-0000-4000-8000-000000000001";
const OTHER_PHONE: &str = "6d000000-0000-4000-8000-000000000002";
const BROWSER: &str = "6d000000-0000-4000-8000-000000000003";
const THEIRS: &str = "6d000000-0000-4000-8000-000000000004";
const NO_DEVICE: &str = "6d000000-0000-4000-8000-0000000000ff";

const NOT_IN_PROJECT: &str = "You are not authorized to access this project's data.";
const DEVICE_NOT_FOUND: &str = "Device not found";
const TOKEN_REQUIRED: &str = "Device token is required";
const PUSH_IS_OFF: &str = "Push notifications are turned off on this server. Your administrator can turn them on in the Admin Dashboard, under Settings > Push Notifications.";

/// A phone of `user` in `project`, registered under `token` and paged through it.
fn phone(id: &str, project: &str, user: &str, token: &str) -> PushDeviceRecord {
    PushDeviceRecord {
        id: id.to_string(),
        project_id: project.to_string(),
        user_id: user.to_string(),
        device_token: token.to_string(),
        platform: "ios".to_string(),
        device_name: Some("Olive's iPhone".to_string()),
        is_verified: true,
        critical_alerts_enabled: false,
        critical_alert_sound: "default".to_string(),
        critical_alert_volume: 100,
    }
}

fn browser(id: &str, project: &str, user: &str, token: &str) -> PushDeviceRecord {
    PushDeviceRecord {
        platform: "web".to_string(),
        device_name: Some("Firefox on Linux".to_string()),
        ..phone(id, project, user, token)
    }
}

/// A browser's subscription, as a device keeps it.
fn subscription(id: &str) -> String {
    json!({
        "endpoint": format!("https://fcm.googleapis.com/fcm/send/{id}"),
        "keys": { "p256dh": "a-public-key", "auth": "a-secret" }
    })
    .to_string()
}

async fn stored(fx: &Fixture, id: &str) -> Res<PushDeviceRecord> {
    fx.store
        .get_push_device(id)
        .await?
        .ok_or_else(|| format!("{id} is gone").into())
}

/// The owner is in the other project too.
fn owner_joins_the_other_project(fx: &Fixture) {
    let team = "0e000000-0000-4000-8000-0000000000b1";
    fx.store.insert_team(TeamRecord {
        id: team.to_string(),
        project_id: OTHER_PROJECT.to_string(),
        name: "Owners".to_string(),
        should_have_at_least_one_member: true,
    });
    fx.store.insert_team_member(TeamMemberRecord {
        project_id: OTHER_PROJECT.to_string(),
        ..membership(
            "0e000000-0000-4000-8000-0000000000b2",
            team,
            OWNER,
            "owner@acme.test",
        )
    });
}

/// The owner has left the project they had devices in.
fn owner_leaves(fx: &Fixture) {
    let mut left = membership(OWNER_MEMBERSHIP, OWNERS_TEAM, OWNER, "owner@acme.test");
    left.has_accepted_invitation = false;
    fx.store.insert_team_member(left);
}

async fn ask(fx: &Fixture, uri: &str, body: Value) -> Res<Reply> {
    fx.post(uri).by_owner().json(body).send().await
}

async fn register(fx: &Fixture, body: Value) -> Res<Reply> {
    ask(fx, "/api/user-push/register", body).await
}

#[tokio::test]
async fn a_phone_registers_once_and_says_how_it_is_each_time_the_app_starts() -> TestResult {
    let fx = Fixture::new()?;
    let first = register(
        &fx,
        json!({
            "projectId": PROJECT,
            "deviceToken": " ExponentPushToken[olive] ",
            "deviceType": "ios",
            "deviceName": "Olive's iPhone",
            "isCriticalAlertEnabled": true,
            "criticalAlertSound": "siren",
            "criticalAlertVolume": 80
        }),
    )
    .await?;
    first.assert_ok();
    let id = first.json["deviceId"]
        .as_str()
        .ok_or("deviceId")?
        .to_string();
    assert_eq!(
        first.json,
        json!({
            "success": true,
            "deviceId": id,
            "alreadyRegistered": false,
            "isVerified": true,
            "isCriticalAlertEnabled": true
        })
    );
    let device = stored(&fx, &id).await?;
    assert_eq!(
        (device.user_id.as_str(), device.project_id.as_str()),
        (OWNER, PROJECT)
    );
    assert_eq!(device.device_token, "ExponentPushToken[olive]");
    assert_eq!(device.device_name.as_deref(), Some("Olive's iPhone"));
    assert_eq!(
        (
            device.critical_alert_sound.as_str(),
            device.critical_alert_volume
        ),
        ("siren", 80)
    );

    // The app starts again: the same device, with what the phone says of critical alerts now,
    // and the name and the alarm its owner knows it by.
    let again = register(
        &fx,
        json!({
            "projectId": { "_type": "ObjectID", "value": PROJECT },
            "deviceToken": "ExponentPushToken[olive]",
            "deviceType": "ios",
            "deviceName": "Another name",
            "isCriticalAlertEnabled": "false",
            "criticalAlertSound": "klaxon",
            "criticalAlertVolume": 10
        }),
    )
    .await?;
    assert_eq!(
        again.json,
        json!({
            "success": true,
            "deviceId": id,
            "alreadyRegistered": true,
            "isVerified": true,
            "isCriticalAlertEnabled": false
        })
    );
    let device = stored(&fx, &id).await?;
    assert!(!device.critical_alerts_enabled);
    assert_eq!(device.device_name.as_deref(), Some("Olive's iPhone"));
    assert_eq!(
        (
            device.critical_alert_sound.as_str(),
            device.critical_alert_volume
        ),
        ("siren", 80)
    );
    assert_eq!(fx.store.list_push_devices_for_user(OWNER).await?.len(), 1);
    Ok(())
}

/// Nothing a phone says of its alarm is a reason not to page it. What it does not say, or says
/// in a way this server does not know, is what a phone does until its owner chooses.
#[tokio::test]
async fn a_phone_registers_whatever_it_says_of_its_alarm() -> TestResult {
    let fx = Fixture::new()?;
    let reply = register(
        &fx,
        json!({
            "projectId": PROJECT,
            "deviceToken": "ExponentPushToken[new-app]",
            "deviceType": "android",
            "isCriticalAlertEnabled": "perhaps",
            "criticalAlertSound": "foghorn",
            "criticalAlertVolume": 0.8
        }),
    )
    .await?;
    reply.assert_ok();
    assert_eq!(reply.json["isCriticalAlertEnabled"], false);
    let id = reply.json["deviceId"].as_str().ok_or("deviceId")?;
    let device = stored(&fx, id).await?;
    assert_eq!(
        (
            device.critical_alert_sound.as_str(),
            device.critical_alert_volume
        ),
        ("default", 100)
    );
    assert_eq!(device.device_name.as_deref(), Some("Unknown Device"));
    Ok(())
}

/// A browser cannot ring through silent mode, so it is never answered, or kept, as though it
/// did.
#[tokio::test]
async fn a_browser_registers_without_critical_alerts() -> TestResult {
    let fx = Fixture::new()?;
    let token = subscription("olive");
    let said = json!({
        "projectId": PROJECT,
        "deviceToken": token,
        "deviceType": "web",
        "deviceName": "Firefox on Linux",
        "isCriticalAlertEnabled": true
    });
    let first = register(&fx, said.clone()).await?;
    let id = first.json["deviceId"]
        .as_str()
        .ok_or("deviceId")?
        .to_string();
    assert_eq!(
        first.json,
        json!({
            "success": true,
            "deviceId": id,
            "alreadyRegistered": false,
            "isVerified": true
        })
    );
    assert!(!stored(&fx, &id).await?.critical_alerts_enabled);

    // One whose subscription is gone says so: the Dashboard asks for a new one.
    let gone = ask(&fx, &format!("/api/user-push/{id}/unverify"), json!({})).await?;
    gone.assert_ok();
    let again = register(&fx, said).await?;
    assert_eq!(
        again.json,
        json!({
            "success": true,
            "deviceId": id,
            "alreadyRegistered": true,
            "isVerified": false
        })
    );
    Ok(())
}

#[tokio::test]
async fn a_registration_is_told_what_it_left_out() -> TestResult {
    let fx = Fixture::new()?;
    let kinds = "Device type must be one of: web, ios, android, unifiedpush";
    let good = json!({
        "projectId": PROJECT,
        "deviceToken": "ExponentPushToken[olive]",
        "deviceType": "ios"
    });
    for (field, value, refused) in [
        ("deviceToken", Value::Null, TOKEN_REQUIRED),
        ("deviceToken", json!("  "), TOKEN_REQUIRED),
        ("deviceType", Value::Null, kinds),
        ("deviceType", json!("expo"), kinds),
        ("deviceType", json!("iOS"), kinds),
        ("projectId", Value::Null, "Project ID is required"),
        ("projectId", json!(""), "Project ID is required"),
        ("projectId", json!("nope"), "Project ID is invalid"),
        (
            "projectId",
            json!({ "value": PROJECT }),
            "Project ID is invalid",
        ),
    ] {
        let mut body = good.clone();
        body[field] = value;
        register(&fx, body)
            .await?
            .assert_error(StatusCode::BAD_REQUEST, refused);
    }
    // The project is the one the request names, not the one the caller is looking at.
    let mut elsewhere = good.clone();
    elsewhere["projectId"] = json!(OTHER_PROJECT);
    register(&fx, elsewhere)
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NOT_IN_PROJECT);
    fx.post("/api/user-push/register")
        .json(good)
        .send()
        .await?
        .assert_error(
            StatusCode::UNAUTHORIZED,
            "Authentication required. Please sign in to access this resource.",
        );
    assert!(fx.store.list_push_devices_for_user(OWNER).await?.is_empty());
    Ok(())
}

/// A UnifiedPush app's subscription is read before it is kept: a page that cannot be encrypted
/// for the phone would never reach it.
#[tokio::test]
async fn a_unified_push_phone_registers_with_a_subscription_pages_can_be_encrypted_for(
) -> TestResult {
    let fx = Fixture::new()?;
    let keys = json!({
        "p256dh": "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4",
        "auth": "BTBZMqHH6r4Tts7J_aSIgg"
    });
    let with = |subscription: Value| {
        json!({
            "projectId": PROJECT,
            "deviceToken": match subscription {
                Value::String(text) => text,
                subscription => subscription.to_string(),
            },
            "deviceType": "unifiedpush"
        })
    };
    let endpoint = "https://push.example.com/up/olive";
    for (subscription, refused) in [
        (
            json!("ExponentPushToken[olive]"),
            "The UnifiedPush subscription must be valid JSON.",
        ),
        (
            json!(["a"]),
            "The UnifiedPush subscription must be a JSON object.",
        ),
        (
            json!({ "keys": keys }),
            "The UnifiedPush subscription is missing its endpoint URL.",
        ),
        (
            json!({ "endpoint": "up", "keys": keys }),
            "The UnifiedPush subscription endpoint is not a valid URL.",
        ),
        (
            json!({ "endpoint": "ftp://push.example.com/up", "keys": keys }),
            "The UnifiedPush subscription endpoint must use http or https.",
        ),
        (
            json!({ "endpoint": "https://olive:secret@push.example.com/up", "keys": keys }),
            "The UnifiedPush subscription endpoint must not include embedded credentials.",
        ),
        (
            json!({ "endpoint": endpoint }),
            "The UnifiedPush subscription must include RFC 8291 encryption keys (p256dh and auth).",
        ),
        (
            json!({ "endpoint": endpoint, "keys": { "p256dh": 1, "auth": "a" } }),
            "The UnifiedPush subscription must include string p256dh and auth keys.",
        ),
        (
            json!({ "endpoint": endpoint, "keys": { "p256dh": "AAAA", "auth": keys["auth"] } }),
            "The UnifiedPush p256dh key must be an uncompressed 65-byte P-256 public key.",
        ),
        (
            json!({ "endpoint": endpoint, "keys": { "p256dh": keys["p256dh"], "auth": "AAAA" } }),
            "The UnifiedPush auth secret must be 16 bytes.",
        ),
    ] {
        register(&fx, with(subscription))
            .await?
            .assert_error(StatusCode::BAD_REQUEST, refused);
    }
    let reply = register(&fx, with(json!({ "endpoint": endpoint, "keys": keys }))).await?;
    reply.assert_ok();
    assert_eq!(reply.json["isCriticalAlertEnabled"], false);
    Ok(())
}

#[tokio::test]
async fn nothing_registers_and_nothing_is_tested_while_push_is_off() -> TestResult {
    let fx = Fixture::new()?;
    fx.store
        .upsert_push_device(phone(PHONE, PROJECT, OWNER, "ExponentPushToken[olive]"))
        .await?;
    let mut settings = fx.store.get_global_config().await?;
    settings.disable_push_notifications = true;
    fx.store.set_global_config(settings).await?;

    // Asked before what the request says: a phone is not told to fix a request nothing would
    // come of.
    register(&fx, json!({}))
        .await?
        .assert_error(StatusCode::BAD_REQUEST, PUSH_IS_OFF);
    ask(
        &fx,
        &format!("/api/user-push/{PHONE}/test-notification"),
        json!({}),
    )
    .await?
    .assert_error(StatusCode::BAD_REQUEST, PUSH_IS_OFF);
    // Signing out still unregisters the phone.
    ask(
        &fx,
        "/api/user-push/unregister",
        json!({ "deviceToken": "ExponentPushToken[olive]" }),
    )
    .await?
    .assert_ok();
    assert!(fx.store.get_push_device(PHONE).await?.is_none());
    Ok(())
}

/// The app keeps its data and gets a new token: the device its pages no longer reached is the
/// same phone, with the rules its owner set up for it.
#[tokio::test]
async fn a_phone_whose_token_is_gone_comes_back_as_the_device_it_was() -> TestResult {
    let fx = Fixture::new()?;
    fx.store
        .upsert_push_device(PushDeviceRecord {
            is_verified: false,
            critical_alerts_enabled: true,
            critical_alert_sound: "siren".to_string(),
            critical_alert_volume: 40,
            ..phone(PHONE, PROJECT, OWNER, "ExponentPushToken[old]")
        })
        .await?;
    let reply = register(
        &fx,
        json!({
            "projectId": PROJECT,
            "deviceToken": "ExponentPushToken[new]",
            "previousDeviceToken": "ExponentPushToken[old]",
            "deviceType": "ios",
            "deviceName": "Olive's new name",
            "criticalAlertVolume": 60
        }),
    )
    .await?;
    assert_eq!(
        reply.json,
        json!({
            "success": true,
            "deviceId": PHONE,
            "alreadyRegistered": true,
            "isVerified": true,
            // It did not say: as it was kept.
            "isCriticalAlertEnabled": true
        })
    );
    let device = stored(&fx, PHONE).await?;
    assert_eq!(device.device_token, "ExponentPushToken[new]");
    assert_eq!(device.device_name.as_deref(), Some("Olive's new name"));
    assert!(device.is_verified);
    assert_eq!(
        (
            device.critical_alert_sound.as_str(),
            device.critical_alert_volume
        ),
        ("siren", 60)
    );
    assert_eq!(fx.store.list_push_devices_for_user(OWNER).await?.len(), 1);
    Ok(())
}

/// A tablet set up from a phone's backup says the phone's token as its own earlier one. The
/// phone is still in its owner's pocket: it goes on being paged, and the tablet is a device of
/// its own.
#[tokio::test]
async fn a_phone_that_is_still_paged_is_never_taken_over() -> TestResult {
    let fx = Fixture::new()?;
    fx.store
        .upsert_push_device(phone(PHONE, PROJECT, OWNER, "ExponentPushToken[phone]"))
        .await?;
    let reply = register(
        &fx,
        json!({
            "projectId": PROJECT,
            "deviceToken": "ExponentPushToken[tablet]",
            "previousDeviceToken": "ExponentPushToken[phone]",
            "deviceType": "ios",
            "deviceName": "Olive's iPad"
        }),
    )
    .await?;
    reply.assert_ok();
    assert_eq!(reply.json["alreadyRegistered"], false);
    assert_ne!(reply.json["deviceId"], PHONE);
    let kept = stored(&fx, PHONE).await?;
    assert_eq!(kept.device_token, "ExponentPushToken[phone]");
    assert!(kept.is_verified);

    // Nor is a device of another kind, whatever its token: a browser's is no phone's.
    fx.store
        .upsert_push_device(PushDeviceRecord {
            is_verified: false,
            ..browser(BROWSER, PROJECT, OWNER, "a-lost-subscription")
        })
        .await?;
    register(
        &fx,
        json!({
            "projectId": PROJECT,
            "deviceToken": "ExponentPushToken[third]",
            "previousDeviceToken": "a-lost-subscription",
            "deviceType": "android"
        }),
    )
    .await?
    .assert_ok();
    assert_eq!(
        stored(&fx, BROWSER).await?.device_token,
        "a-lost-subscription"
    );
    Ok(())
}

/// Signing out of the app: the phone is paged for nobody any more, in none of the projects it
/// was registered in, and whoever signs in on it next is not told of the last person's pages.
#[tokio::test]
async fn signing_out_unregisters_a_phone_in_every_project() -> TestResult {
    let fx = Fixture::new()?;
    owner_joins_the_other_project(&fx);
    let token = "ExponentPushToken[olive]";
    for device in [
        phone(PHONE, PROJECT, OWNER, token),
        phone(OTHER_PHONE, OTHER_PROJECT, OWNER, token),
        phone(THEIRS, PROJECT, MEMBER, token),
    ] {
        fx.store.upsert_push_device(device).await?;
    }
    let done = json!({ "success": true, "message": "Device unregistered successfully" });
    // One more time answers the same: there is nothing left to do.
    for _ in 0..2 {
        let reply = ask(
            &fx,
            "/api/user-push/unregister",
            json!({ "deviceToken": token }),
        )
        .await?;
        reply.assert_ok();
        assert_eq!(reply.json, done);
        assert!(fx.store.list_push_devices_for_user(OWNER).await?.is_empty());
    }
    assert!(fx.store.get_push_device(THEIRS).await?.is_some());
    ask(
        &fx,
        "/api/user-push/unregister",
        json!({ "deviceId": THEIRS }),
    )
    .await?
    .assert_error(StatusCode::BAD_REQUEST, TOKEN_REQUIRED);
    Ok(())
}

#[tokio::test]
async fn a_browsers_new_subscription_is_carried_by_its_devices() -> TestResult {
    let fx = Fixture::new()?;
    owner_joins_the_other_project(&fx);
    let (old, new) = (subscription("old"), subscription("new"));
    for device in [
        PushDeviceRecord {
            is_verified: false,
            ..browser(BROWSER, PROJECT, OWNER, &old)
        },
        browser(PHONE, OTHER_PROJECT, OWNER, &old),
        // Registered with the new one already: the old device would be a second copy of every
        // notification.
        browser(OTHER_PHONE, OTHER_PROJECT, OWNER, &new),
        browser(THEIRS, PROJECT, MEMBER, &old),
    ] {
        fx.store.upsert_push_device(device).await?;
    }
    let uri = "/api/user-push/subscription-change";
    let reply = ask(
        &fx,
        uri,
        json!({ "oldDeviceToken": old, "newDeviceToken": new }),
    )
    .await?;
    assert_eq!(reply.json, json!({ "success": true, "devicesUpdated": 1 }));
    let carried = stored(&fx, BROWSER).await?;
    assert_eq!(
        (carried.device_token, carried.is_verified),
        (new.clone(), true)
    );
    let marked = stored(&fx, PHONE).await?;
    assert_eq!(
        (marked.device_token, marked.is_verified),
        (old.clone(), false)
    );
    assert!(stored(&fx, OTHER_PHONE).await?.is_verified);
    assert_eq!(stored(&fx, THEIRS).await?.device_token, old);

    // The browser has none any more: its devices stop being paged now, not at the next page.
    let reply = ask(
        &fx,
        uri,
        json!({ "oldDeviceToken": new, "newDeviceToken": null }),
    )
    .await?;
    assert_eq!(reply.json, json!({ "success": true, "devicesUpdated": 2 }));
    for id in [BROWSER, OTHER_PHONE] {
        let device = stored(&fx, id).await?;
        assert_eq!(
            (device.device_token, device.is_verified),
            (new.clone(), false)
        );
    }
    // Nothing was replaced.
    let reply = ask(
        &fx,
        uri,
        json!({ "oldDeviceToken": new, "newDeviceToken": new }),
    )
    .await?;
    assert_eq!(reply.json, json!({ "success": true, "devicesUpdated": 0 }));
    assert!(!stored(&fx, BROWSER).await?.is_verified);
    Ok(())
}

/// Somebody who left a project gives themselves no new way to be reached by it.
#[tokio::test]
async fn a_new_subscription_reaches_no_project_its_person_has_left() -> TestResult {
    let fx = Fixture::new()?;
    let (old, new) = (subscription("old"), subscription("new"));
    fx.store
        .upsert_push_device(browser(BROWSER, PROJECT, OWNER, &old))
        .await?;
    owner_leaves(&fx);
    let reply = ask(
        &fx,
        "/api/user-push/subscription-change",
        json!({ "oldDeviceToken": old, "newDeviceToken": new }),
    )
    .await?;
    assert_eq!(reply.json, json!({ "success": true, "devicesUpdated": 0 }));
    assert_eq!(stored(&fx, BROWSER).await?.device_token, old);
    Ok(())
}

#[tokio::test]
async fn a_new_subscription_is_told_why_nothing_could_be_sent_to_it() -> TestResult {
    let fx = Fixture::new()?;
    let old = subscription("old");
    let keys = json!({ "p256dh": "a-public-key", "auth": "a-secret" });
    let at = |endpoint: &str| json!({ "endpoint": endpoint, "keys": keys }).to_string();
    let uri = "/api/user-push/subscription-change";
    for (new, refused) in [
        (json!(""), "A web push subscription is required."),
        (json!(7), "A web push subscription is required."),
        (json!("abc"), "The web push subscription is not JSON."),
        (
            json!("[1]"),
            "The web push subscription is not a subscription.",
        ),
        (
            json!(json!({ "keys": keys }).to_string()),
            "Web push subscription is missing its endpoint and cannot be delivered.",
        ),
        (
            json!(at("not a url")),
            "Web push subscription endpoint is not a valid URL.",
        ),
        (
            json!(at("http://fcm.googleapis.com/fcm/send/a")),
            "Web push subscription endpoint must use https.",
        ),
        (
            json!(at("https://push.attacker.example/a")),
            "Web push subscription endpoint push.attacker.example is not a recognised browser push service and will not be contacted.",
        ),
        (
            json!(json!({ "endpoint": "https://fcm.googleapis.com/fcm/send/a" }).to_string()),
            "The web push subscription is missing the keys notifications are encrypted with.",
        ),
    ] {
        ask(
            &fx,
            uri,
            json!({ "oldDeviceToken": old, "newDeviceToken": new }),
        )
        .await?
        .assert_error(StatusCode::BAD_REQUEST, refused);
    }
    ask(&fx, uri, json!({ "newDeviceToken": null }))
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "oldDeviceToken is required");
    ask(&fx, uri, json!({ "oldDeviceToken": old }))
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "newDeviceToken is required: the new subscription, or null when the browser has none",
        );
    Ok(())
}

/// The Dashboard says that a browser is registered when the server does. It was also said of one
/// whose push service no page goes to.
#[tokio::test]
async fn a_browser_nothing_could_be_sent_to_is_not_registered() -> TestResult {
    let fx = Fixture::new()?;
    let keys = json!({ "p256dh": "a-public-key", "auth": "a-secret" });
    let at = |endpoint: &str| json!({ "endpoint": endpoint, "keys": keys }).to_string();
    let good = at("https://updates.push.services.mozilla.com/wpush/v2/olive");
    let browser =
        |token: &str| json!({ "projectId": PROJECT, "deviceToken": token, "deviceType": "web" });
    for (token, refused) in [
        ("abc", "The web push subscription is not JSON."),
        (
            &at("https://push.olive.example/a"),
            "Web push subscription endpoint push.olive.example is not a recognised browser push service and will not be contacted.",
        ),
        (
            &json!({ "endpoint": "https://web.push.apple.com/a" }).to_string(),
            "The web push subscription is missing the keys notifications are encrypted with.",
        ),
    ] {
        register(&fx, browser(token))
            .await?
            .assert_error(StatusCode::BAD_REQUEST, refused);
    }
    assert!(fx.store.list_push_devices_for_user(OWNER).await?.is_empty());

    register(&fx, browser(&good)).await?.assert_ok();
    let devices = fx.store.list_push_devices_for_user(OWNER).await?;
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].device_token, good);
    Ok(())
}

#[tokio::test]
async fn critical_alerts_are_set_on_the_phone_the_request_names() -> TestResult {
    let fx = Fixture::new()?;
    owner_joins_the_other_project(&fx);
    let token = "ExponentPushToken[olive]";
    for device in [
        phone(PHONE, PROJECT, OWNER, token),
        phone(OTHER_PHONE, OTHER_PROJECT, OWNER, token),
        phone(BROWSER, PROJECT, OWNER, "ExponentPushToken[tablet]"),
        phone(THEIRS, PROJECT, MEMBER, token),
    ] {
        fx.store.upsert_push_device(device).await?;
    }
    let uri = "/api/user-push/critical-alerts";
    for (stated, is_enabled) in [
        (json!(true), true),
        (json!("false"), false),
        (json!("true"), true),
    ] {
        let reply = ask(
            &fx,
            uri,
            json!({ "deviceToken": token, "isEnabled": stated }),
        )
        .await?;
        assert_eq!(
            reply.json,
            json!({
                "success": true,
                "isCriticalAlertEnabled": is_enabled,
                "devicesUpdated": 2
            })
        );
    }
    // Which phone, and what for, is never guessed: "off" would leave somebody asleep through a
    // page, and "on" would wake a phone nobody named.
    for (body, refused) in [
        (json!({ "isEnabled": true }), TOKEN_REQUIRED),
        (json!({ "deviceToken": token }), "isEnabled is required"),
        (
            json!({ "deviceToken": token, "isEnabled": null }),
            "isEnabled is required",
        ),
        (
            json!({ "deviceToken": token, "isEnabled": 0 }),
            "isEnabled must be either true or false.",
        ),
        (
            json!({ "deviceToken": "ExponentPushToken[nobody]", "isEnabled": false }),
            "No registered device was found for this device token.",
        ),
    ] {
        ask(&fx, uri, body)
            .await?
            .assert_error(StatusCode::BAD_REQUEST, refused);
    }

    let uri = "/api/user-push/critical-alert-preferences";
    let reply = ask(
        &fx,
        uri,
        json!({ "deviceToken": token, "sound": "siren", "volume": 80 }),
    )
    .await?;
    assert_eq!(
        reply.json,
        json!({
            "success": true,
            "criticalAlertSound": "siren",
            "criticalAlertVolume": 80,
            "devicesUpdated": 2
        })
    );
    // One alone leaves the other as it was, and is answered alone.
    let reply = ask(&fx, uri, json!({ "deviceToken": token, "volume": 30.0 })).await?;
    assert_eq!(
        reply.json,
        json!({ "success": true, "criticalAlertVolume": 30, "devicesUpdated": 2 })
    );
    let sounds = "sound must be one of: default, klaxon, siren, digital, smoke_alarm, rising.";
    let volumes = "volume must be a whole number from 10 to 100.";
    for (body, refused) in [
        (json!({ "sound": "siren" }), TOKEN_REQUIRED),
        (json!({ "deviceToken": token, "sound": "foghorn" }), sounds),
        (json!({ "deviceToken": token, "sound": 3 }), sounds),
        (json!({ "deviceToken": token, "volume": 5 }), volumes),
        (json!({ "deviceToken": token, "volume": 42.5 }), volumes),
        (json!({ "deviceToken": token, "volume": "80" }), volumes),
        (
            json!({ "deviceToken": token }),
            "Give a critical alert sound, a critical alert volume, or both.",
        ),
    ] {
        ask(&fx, uri, body)
            .await?
            .assert_error(StatusCode::BAD_REQUEST, refused);
    }

    for id in [PHONE, OTHER_PHONE] {
        let device = stored(&fx, id).await?;
        assert!(device.critical_alerts_enabled);
        assert_eq!(
            (
                device.critical_alert_sound.as_str(),
                device.critical_alert_volume
            ),
            ("siren", 30)
        );
    }
    for id in [BROWSER, THEIRS] {
        let device = stored(&fx, id).await?;
        assert!(!device.critical_alerts_enabled);
        assert_eq!(
            (
                device.critical_alert_sound.as_str(),
                device.critical_alert_volume
            ),
            ("default", 100)
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_browser_is_given_no_alarm() -> TestResult {
    let fx = Fixture::new()?;
    let token = subscription("olive");
    fx.store
        .upsert_push_device(browser(BROWSER, PROJECT, OWNER, &token))
        .await?;
    for (uri, body) in [
        (
            "/api/user-push/critical-alerts",
            json!({ "deviceToken": token, "isEnabled": true }),
        ),
        (
            "/api/user-push/critical-alert-preferences",
            json!({ "deviceToken": token, "sound": "siren" }),
        ),
    ] {
        ask(&fx, uri, body).await?.assert_error(
            StatusCode::BAD_REQUEST,
            "Critical alerts are only available on iOS and Android devices.",
        );
    }
    let kept = stored(&fx, BROWSER).await?;
    assert!(!kept.critical_alerts_enabled);
    assert_eq!(kept.critical_alert_sound, "default");
    Ok(())
}

/// What the device is told is tested with a push service in `push_devices_pg.rs`.
#[tokio::test]
async fn a_test_is_answered_with_whether_it_was_a_critical_one() -> TestResult {
    let fx = Fixture::new()?;
    fx.store
        .upsert_push_device(phone(PHONE, PROJECT, OWNER, "ExponentPushToken[olive]"))
        .await?;
    let uri = format!("/api/user-push/{PHONE}/test-notification");
    for is_critical in [false, true] {
        fx.store
            .upsert_push_device(PushDeviceRecord {
                critical_alerts_enabled: is_critical,
                ..phone(PHONE, PROJECT, OWNER, "ExponentPushToken[olive]")
            })
            .await?;
        assert_eq!(
            ask(&fx, &uri, json!({})).await?.json,
            json!({
                "success": true,
                "message": "Test notification sent successfully",
                "isCriticalAlert": is_critical
            })
        );
    }
    // A device its pages no longer reach says how it comes back, and is sent nothing.
    ask(&fx, &format!("/api/user-push/{PHONE}/unverify"), json!({}))
        .await?
        .assert_ok();
    ask(&fx, &uri, json!({})).await?.assert_error(
        StatusCode::BAD_REQUEST,
        "This device no longer receives push notifications. Open the mobile app on it to register it again.",
    );
    fx.store
        .upsert_push_device(PushDeviceRecord {
            is_verified: false,
            ..browser(BROWSER, PROJECT, OWNER, &subscription("olive"))
        })
        .await?;
    ask(
        &fx,
        &format!("/api/user-push/{BROWSER}/test-notification"),
        json!({}),
    )
    .await?
    .assert_error(
        StatusCode::BAD_REQUEST,
        "This device no longer receives push notifications. Register it again from the browser or app it belongs to.",
    );
    Ok(())
}

/// Somebody else's device is answered like one that does not exist, on every route that names a
/// device by its id.
#[tokio::test]
async fn a_push_device_is_only_its_owners_to_change() -> TestResult {
    let fx = Fixture::new()?;
    fx.store
        .upsert_push_device(phone(THEIRS, PROJECT, MEMBER, "ExponentPushToken[milo]"))
        .await?;
    for action in ["test-notification", "verify", "unverify"] {
        for id in [THEIRS, NO_DEVICE, "nope"] {
            ask(&fx, &format!("/api/user-push/{id}/{action}"), json!({}))
                .await?
                .assert_error(StatusCode::BAD_REQUEST, DEVICE_NOT_FOUND);
        }
    }
    assert!(stored(&fx, THEIRS).await?.is_verified);
    Ok(())
}

#[tokio::test]
async fn somebody_who_left_can_only_stop_a_device_from_being_paged() -> TestResult {
    let fx = Fixture::new()?;
    let token = "ExponentPushToken[olive]";
    fx.store
        .upsert_push_device(phone(PHONE, PROJECT, OWNER, token))
        .await?;
    owner_leaves(&fx);
    let stopped = ask(&fx, &format!("/api/user-push/{PHONE}/unverify"), json!({})).await?;
    stopped.assert_ok();
    assert_eq!(stopped.json, json!({}));
    assert!(!stored(&fx, PHONE).await?.is_verified);
    for (uri, body) in [
        (format!("/api/user-push/{PHONE}/verify"), json!({})),
        (
            format!("/api/user-push/{PHONE}/test-notification"),
            json!({}),
        ),
        (
            "/api/user-push/register".to_string(),
            json!({ "projectId": PROJECT, "deviceToken": token, "deviceType": "ios" }),
        ),
    ] {
        ask(&fx, &uri, body)
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NOT_IN_PROJECT);
    }
    assert!(!stored(&fx, PHONE).await?.is_verified);
    // Signing out of the app is theirs to do too.
    ask(
        &fx,
        "/api/user-push/unregister",
        json!({ "deviceToken": token }),
    )
    .await?
    .assert_ok();
    assert!(fx.store.get_push_device(PHONE).await?.is_none());
    Ok(())
}

/// An AI client that was only given leave to read changes nothing of its person's phones, and
/// a project's API key, which is no person, has none.
#[tokio::test]
async fn a_credential_that_only_reads_changes_no_device() -> TestResult {
    let fx = Fixture::new()?;
    let token = "ExponentPushToken[olive]";
    let web = subscription("olive");
    fx.store
        .upsert_push_device(phone(PHONE, PROJECT, OWNER, token))
        .await?;
    fx.store
        .upsert_push_device(browser(BROWSER, PROJECT, OWNER, &web))
        .await?;
    for (uri, body) in [
        (
            "/api/user-push/register".to_string(),
            json!({ "projectId": PROJECT, "deviceToken": "ExponentPushToken[new]", "deviceType": "ios" }),
        ),
        (
            "/api/user-push/unregister".to_string(),
            json!({ "deviceToken": token }),
        ),
        (
            "/api/user-push/subscription-change".to_string(),
            json!({ "oldDeviceToken": web, "newDeviceToken": null }),
        ),
        (
            "/api/user-push/critical-alerts".to_string(),
            json!({ "deviceToken": token, "isEnabled": true }),
        ),
        (
            "/api/user-push/critical-alert-preferences".to_string(),
            json!({ "deviceToken": token, "volume": 10 }),
        ),
        (format!("/api/user-push/{PHONE}/unverify"), json!({})),
        (format!("/api/user-push/{PHONE}/verify"), json!({})),
        (
            format!("/api/user-push/{PHONE}/test-notification"),
            json!({}),
        ),
    ] {
        let refused = fx
            .post(&uri)
            .through_read_only_mcp()
            .json(body.clone())
            .send()
            .await?;
        assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{uri}");
        assert!(
            refused.message().contains("read-only"),
            "{uri}: {}",
            refused.json
        );
        for call in [
            fx.post(&uri).with_api_key(),
            fx.post(&uri).with_read_only_api_key(),
        ] {
            call.json(body.clone()).send().await?.assert_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "A logged-in user session is required.",
            );
        }
    }
    let mut kept = fx.store.list_push_devices_for_user(OWNER).await?;
    kept.sort_by(|a, b| a.id.cmp(&b.id));
    assert_eq!(kept.len(), 2);
    assert!(kept.iter().all(|device| device.is_verified));
    assert_eq!(
        (
            kept[0].critical_alerts_enabled,
            kept[0].critical_alert_volume
        ),
        (false, 100)
    );
    Ok(())
}
