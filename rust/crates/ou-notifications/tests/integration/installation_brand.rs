//! What leaves an installation that goes by a name of its own: every text message, call and push
//! message says that name where it was written with OneUptime's, whoever sends it. An installation
//! without a name of its own, or without a license for it, goes by OneUptime's.
//!
//! Each test runs in a process of its own, so the name it sets is no other test's.

use std::collections::BTreeMap;
use std::sync::Arc;

use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::email_settings::{
    global_email_provider_server, MailTransportType, ServerEmailSettings, ServerEmailSettingsRead,
};
use ou_notifications::push_support::{
    generate_vapid_key_pair, send_push_to_device, DevicePushMessage, DEFAULT_WEB_PUSH_ICON,
};
use ou_notifications::telephony_config::{
    build_notification_sms, count_sms_segments, fit_notification_sms_for_sending,
};
use ou_notifications::voice_sms::{GatewayInLanguage, MessageAbout, OutgoingMessage};
use ou_notifications::{
    project_call_sms_config_to_alternative_config, set_installation_brand,
    AlternativeProviderConfig, ExpoPushClient, InstallationBrand, PushDeliveryLevel,
    TelephonyProviderKind, TwilioClient, TwimlStep, UnifiedPushDeviceKeys,
};
use serde_json::{json, Value};

use crate::support::{Answer, Captured, FakeServer, TestResult};
use crate::telephony_support::{
    dispatcher_asking, loopback_dispatcher, project_config, provider_accounts, PUBLIC_URL,
};

/// Whom the push services are told sends.
const VAPID_SUBJECT: &str = "https://oneuptime.example.com";

const TO: &str = "+15551112222";
const ICON: &str = "/api/branding/favicon";
/// The name of its own an installation has, and the one that is read then.
const NAMES: [(Option<&str>, &str); 2] = [(None, "OneUptime"), (Some("Acme Ops"), "Acme Ops")];

fn go_by(own_name: Option<&'static str>) {
    set_installation_brand(Arc::new(move || InstallationBrand {
        product_name: own_name.map(str::to_owned),
        icon_url: own_name.map(|_| ICON.to_owned()),
        ..InstallationBrand::default()
    }));
}

/// A call that asks for a key.
fn steps() -> [TwimlStep; 2] {
    [
        TwimlStep::Say {
            message: "This is a page from OneUptime.".to_owned(),
        },
        TwimlStep::Gather {
            action_url: format!("{PUBLIC_URL}/api/keys"),
            num_digits: 1,
            timeout_seconds: 10,
            intro_message: "Press 1 to tell OneUptime.".to_owned(),
            no_input_message: Some("OneUptime heard nothing.".to_owned()),
        },
    ]
}

/// All that a request says, however its body is written.
fn said(request: &Captured) -> String {
    if request
        .header("content-type")
        .starts_with("application/x-www-form-urlencoded")
    {
        let values: Vec<String> = request.form().into_iter().map(|(_, value)| value).collect();
        return values.join("\n");
    }
    String::from_utf8_lossy(&request.body).into_owned()
}

/// OneUptime's name as it is written, or as a voice says it.
fn names_oneuptime(said: &str) -> bool {
    said.contains("OneUptime") || said.contains("One Uptime")
}

#[tokio::test]
async fn a_text_message_and_a_call_through_twilio_say_the_installation_s_name() -> TestResult {
    let server = FakeServer::start(vec![Answer::json(201, &json!({ "sid": "SM1" }))]).await?;
    let sid = concat!("AC", "0123456789abcdef0123456789abcdef");
    let twilio = TwilioClient::new(sid, "token", "+15550000000", Some(server.base.clone()));
    for (at, (own, name)) in NAMES.into_iter().enumerate() {
        go_by(own);
        twilio
            .send_sms(TO, "OneUptime: DB down. Open OneUptime.", None)
            .await?;
        assert_eq!(
            server.request(2 * at)?.form_field("Body"),
            format!("{name}: DB down. Open {name}.")
        );

        twilio
            .make_call(TO, &steps(), "en-US", None, None, None)
            .await?;
        let call = server.request(2 * at + 1)?.form_field("Twiml");
        let spoken = own.unwrap_or("One Uptime");
        for sentence in [
            format!("This is a page from {spoken}."),
            format!("Press 1 to tell {spoken}."),
            format!("{spoken} heard nothing."),
        ] {
            assert!(call.contains(&sentence), "{call}");
        }
        assert_eq!(names_oneuptime(&call), own.is_none(), "{call}");
    }
    Ok(())
}

/// Also what a call asks, and what it says when no key is pressed.
#[tokio::test]
async fn every_other_provider_is_given_the_installation_s_name() -> TestResult {
    // These ask what a call says once it is answered.
    let asks_later = ["Plivo", "Azure Communication Services"];
    let steps = steps();
    for (own, name) in NAMES {
        go_by(own);
        for account in provider_accounts()? {
            for &is_call in account.channels {
                let what = format!("{}, a call: {is_call}, {name}", account.provider);
                let settings = account.settings.clone();
                let saved = project_config(account.provider, settings, &account.secrets);
                let config = project_call_sms_config_to_alternative_config(&saved)
                    .ok_or_else(|| format!("{what}: no such provider"))?
                    .for_message(OutgoingMessage {
                        is_call,
                        public_url: PUBLIC_URL,
                        log: Some(("log-1".to_owned(), "token-1")),
                        steps: if is_call { &steps } else { &[] },
                        ..OutgoingMessage::default()
                    });
                let taken = json!({ "messages": [{ "status": "0" }] });
                let server = FakeServer::start(vec![Answer::json(200, &taken)]).await?;
                dispatcher_asking(&server.base)?
                    .dispatch(&config, TO, "OneUptime: DB down.", is_call)
                    .await
                    .map_err(|error| format!("{what}: {error}"))?;
                let sent = said(&server.request(0)?);
                let says_it_now = !(is_call && asks_later.contains(&account.provider));
                assert_eq!(
                    sent.contains("Acme Ops"),
                    own.is_some() && says_it_now,
                    "{what}: {sent}"
                );
                assert_eq!(
                    names_oneuptime(&sent),
                    own.is_none() && says_it_now,
                    "{what}: {sent}"
                );
            }
        }
    }
    Ok(())
}

/// It is told what to say in the language of the person as well.
#[tokio::test]
async fn the_server_s_own_gateway_is_given_the_installation_s_name() -> TestResult {
    let server = FakeServer::start(vec![Answer::json(200, &json!({}))]).await?;
    let gateway = AlternativeProviderConfig {
        kind: TelephonyProviderKind::Gateway,
        base_url: server.base.clone(),
        api_key: "secret".to_owned(),
        about: MessageAbout {
            in_language: Some(GatewayInLanguage {
                language: "de".to_owned(),
                message: "Das ist OneUptime.".to_owned(),
            }),
            ..MessageAbout::default()
        },
        ..AlternativeProviderConfig::default()
    };
    for (at, (own, name)) in NAMES.into_iter().enumerate() {
        go_by(own);
        loopback_dispatcher()
            .dispatch(&gateway, TO, "This is OneUptime.", true)
            .await?;
        let sent = server.request(at)?.json()?;
        assert_eq!(sent["message"], format!("This is {name}."));
        assert_eq!(sent["inLanguage"]["message"], format!("Das ist {name}."));
    }
    Ok(())
}

#[tokio::test]
async fn a_push_message_shows_the_installation_s_name_and_icon() -> TestResult {
    let taken = json!({ "success": true, "data": [{ "status": "ok", "id": "ticket" }] });
    let server = FakeServer::start(vec![Answer::json(200, &taken)]).await?;
    let app = ExpoPushClient::through_relay(&server.base, &server.base);
    let policy = SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    };
    let keys = generate_vapid_key_pair()?;
    let device = UnifiedPushDeviceKeys::generate()?;
    let subscription = json!({
        "endpoint": server.base,
        "keys": { "p256dh": device.p256dh, "auth": device.auth },
    })
    .to_string();
    let to_an_app = "ExponentPushToken[abc]";
    let message = |device_token, device_type| DevicePushMessage {
        device_token,
        device_type: Some(device_type),
        title: "TEST: OneUptime On-Call Test Page",
        body: "Open OneUptime to answer.",
        url: None,
        level: PushDeliveryLevel::Standard,
        sound_name: None,
        volume: None,
        category_id: None,
        data: BTreeMap::new(),
        tag: None,
        icon: None,
        badge: None,
        require_interaction: false,
    };
    for (at, (own, name)) in NAMES.into_iter().enumerate() {
        go_by(own);
        for message in [message(&subscription, "web"), message(to_an_app, "ios")] {
            let sent =
                send_push_to_device(&message, &app, Some(&keys), VAPID_SUBJECT, false, &policy)
                    .await;
            assert!(sent.accepted, "{sent:?}");
        }
        let title = format!("TEST: {name} On-Call Test Page");
        let body = format!("Open {name} to answer.");

        let request = server.request(2 * at)?;
        let shown: Value =
            serde_json::from_slice(&device.decrypt_rfc8291_aes128gcm(&request.body)?)?;
        assert_eq!(shown["title"], title);
        assert_eq!(shown["body"], body);
        assert_eq!(
            shown["icon"],
            own.map_or(DEFAULT_WEB_PUSH_ICON, |_| ICON),
            "{shown}"
        );

        let to_the_app = said(&server.request(2 * at + 1)?);
        assert!(to_the_app.contains(&title), "{to_the_app}");
        assert!(to_the_app.contains(&body), "{to_the_app}");
    }
    Ok(())
}

/// The name is put in before a text is made to fit, so a longer one does not make it two messages.
#[test]
fn a_text_message_is_made_to_fit_with_the_installation_s_name() {
    let sentence = "Incident INC-42 (Checkout is down) was assigned to you. ".to_owned()
        + "https://status.example.com/l/a1b2c3";
    let written = build_notification_sms(&sentence);
    assert_eq!(fit_notification_sms_for_sending(&written), written);
    assert_eq!(count_sms_segments(&written), 1);

    let name = "Acme Operations Center";
    go_by(Some(name));
    let sent = fit_notification_sms_for_sending(&written);
    // How to turn it off gives way to the name.
    assert_eq!(sent, format!("{name}: {sentence}"));
    assert_eq!(count_sms_segments(&sent), 1);
    // It has the name already when it is sent.
    assert_eq!(ou_notifications::installation_brand().text(&sent), sent);
}

#[test]
fn an_email_is_from_the_installation_where_its_settings_name_nobody() -> TestResult {
    let read = |from_name: Option<&str>| ServerEmailSettingsRead {
        settings: Some(ServerEmailSettings {
            resend_api_key: Some("made-up-for-a-test".to_owned()),
            resend_from_email: Some("noreply@example.com".to_owned()),
            resend_from_name: from_name.map(str::to_owned),
            ..ServerEmailSettings::default()
        }),
        ..ServerEmailSettingsRead::default()
    };
    for (own, name) in NAMES {
        go_by(own);
        for (from_name, sender) in [(None, name), (Some(" "), name), (Some("Ops"), "Ops")] {
            let server =
                global_email_provider_server(&read(from_name), MailTransportType::Resend, "")
                    .map_err(|missing| missing.to_string())?;
            assert_eq!(server.from_name, sender);
        }
    }
    Ok(())
}
