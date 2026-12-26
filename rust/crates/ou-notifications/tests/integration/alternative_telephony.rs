//! Texts and calls through the providers that are not Twilio, against a local stand-in: what a
//! message is known by, why one was not taken, and which servers are never asked. What each
//! provider is asked for is held against Node in `provider_requests.rs`.
use crate::support::{refused_url, Answer, Captured, FakeServer, TestResult};
use crate::telephony_support::{
    dispatcher_asking, loopback_dispatcher, project_config, provider_accounts, ready_for_message,
    ProviderAccount, PUBLIC_URL,
};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_i18n::ServerTranslator;
use ou_notifications::voice_sms::{CallWords, OutgoingMessage, Sender, Speaker};
use ou_notifications::{
    build_azure_acs_recognize_payload, build_plivo_voice_xml_with_steps,
    build_sinch_ace_dtmf_svaml, build_telnyx_texml_with_gather,
    project_call_sms_config_to_alternative_config, AlternativeCallGather,
    AlternativeProviderConfig, AlternativeTelephonyDispatcher, TelephonyError,
    TelephonyProviderKind, TwimlStep,
};
use serde_json::{json, Value};
use std::time::Duration;

type Failure = Box<dyn std::error::Error>;

/// A server the tests name themselves.
fn config(kind: TelephonyProviderKind, base: &str) -> AlternativeProviderConfig {
    AlternativeProviderConfig {
        kind,
        base_url: format!("{base}/"),
        api_key: "key-1".to_owned(),
        api_secret: Some("secret-1".to_owned()),
        from: "+15550000000".to_owned(),
        ..AlternativeProviderConfig::default()
    }
}

fn telnyx() -> Result<AlternativeProviderConfig, Failure> {
    let settings = json!({ "fromNumber": "+15550000000" });
    let secrets = json!({ "apiKey": "key-1" });
    Ok(ready_for_message("Telnyx", settings, &secrets, false)?)
}

fn template_at(url: &str, is_call: bool) -> Result<AlternativeProviderConfig, Failure> {
    let settings = json!({ "url": url, "fromNumber": "+15550000000" });
    Ok(ready_for_message(
        "HTTP Template",
        settings,
        &json!({}),
        is_call,
    )?)
}

/// Sends one SMS on `config` to a provider that answers `answer`: what it was asked, and what
/// the message is known by.
async fn sms_through(
    config: &AlternativeProviderConfig,
    answer: Answer,
) -> Result<(Captured, Option<String>), Failure> {
    let server = FakeServer::start(vec![answer]).await?;
    let taken = dispatcher_asking(&server.base)?
        .dispatch(config, "+15551112222", "Disk full on db-1", false)
        .await?;
    assert_eq!(taken.provider, config.kind);
    Ok((server.request(0)?, taken.external_id))
}

#[tokio::test]
async fn plivo_account_cannot_leave_its_path_segment() -> TestResult {
    let config = ready_for_message(
        "Plivo",
        json!({ "authId": "MA1/../x", "fromNumber": "+15550000000" }),
        &json!({ "authToken": "token-1" }),
        false,
    )?;
    let (request, _) = sms_through(&config, Answer::json(200, &json!({}))).await?;
    assert_eq!(request.path, "/v1/Account/MA1%2F%2E%2E%2Fx/Message/");
    Ok(())
}

const AZURE_KEY: &str = "c2VjcmV0LWFjY2Vzcy1rZXktYnl0ZXM=";

#[tokio::test]
async fn azure_text_is_signed_with_the_access_key_never_sent() -> TestResult {
    // The access key itself went out as the Authorization header, which Azure refused.
    let config = ready_for_message(
        "Azure Communication Services",
        json!({ "endpoint": "https://acme.communication.azure.com", "fromNumber": "+15550000000" }),
        &json!({ "accessKey": AZURE_KEY }),
        false,
    )?;
    let taken = json!({ "value": [{ "to": "+15551112222", "messageId": "az-msg-1" }] });
    let (request, id) = sms_through(&config, Answer::json(202, &taken)).await?;
    assert_eq!(id.as_deref(), Some("az-msg-1"));
    assert!(request
        .headers
        .values()
        .all(|value| !String::from_utf8_lossy(value.as_bytes()).contains(AZURE_KEY)));
    assert!(!String::from_utf8_lossy(&request.body).contains(AZURE_KEY));
    Ok(())
}

#[tokio::test]
async fn azure_needs_a_base64_access_key_and_an_address_of_azure() -> TestResult {
    for (endpoint, key, word) in [
        ("https://acme.communication.azure.com", "key-1", "base64"),
        ("acme.communication.azure.com", AZURE_KEY, "Endpoint"),
        ("https://azure.example.com", AZURE_KEY, "Endpoint"),
        ("http://acme.communication.azure.com", AZURE_KEY, "Endpoint"),
    ] {
        let config = ready_for_message(
            "Azure Communication Services",
            json!({ "endpoint": endpoint, "fromNumber": "+15550000000" }),
            &json!({ "accessKey": key }),
            false,
        )?;
        let error = AlternativeTelephonyDispatcher::new()
            .dispatch(&config, "+1555", "hi", false)
            .await
            .err()
            .ok_or("sent")?;
        assert!(
            matches!(&error, TelephonyError::Validation(why) if why.contains(word)),
            "{endpoint}: {error}"
        );
    }
    Ok(())
}

/// What the provider of `account` is asked for an SMS, or for a call, of a project that has its
/// calls find out about voicemail, or does not.
async fn asked_for(
    account: &ProviderAccount,
    is_call: bool,
    detects_voicemail: bool,
) -> Result<Value, Failure> {
    let saved = project_config(account.provider, account.settings.clone(), &account.secrets);
    let config = project_call_sms_config_to_alternative_config(&saved).ok_or("no such provider")?;
    let config = config.for_message(OutgoingMessage {
        is_call,
        public_url: PUBLIC_URL,
        log: Some(("log-1".to_owned(), "token-1")),
        detects_voicemail,
        ..OutgoingMessage::default()
    });
    let server = FakeServer::start(vec![Answer::json(200, &json!({}))]).await?;
    // It may not be the answer the provider gives. What it was asked counts here.
    let _ = dispatcher_asking(&server.base)?
        .dispatch(&config, "+15551112222", "Disk full", is_call)
        .await;
    Ok(server.request(0)?.json()?)
}

/// They charge for the check, so it is asked for only where the project wants it. The call goes on
/// meanwhile, for a person who picks up waits for its words.
#[tokio::test]
async fn telnyx_vonage_and_plivo_find_out_about_voicemail_where_the_project_wants_it() -> TestResult
{
    let mut checked = Vec::new();
    for account in provider_accounts()? {
        let provider = account.provider;
        if !["Telnyx", "Vonage", "Plivo"].contains(&provider) {
            continue;
        }
        let without = asked_for(&account, true, false).await?;
        let check = match provider {
            "Telnyx" => json!({
                "MachineDetection": "DetectMessageEnd",
                "AsyncAmd": true,
                "AsyncAmdStatusCallback": without["StatusCallback"],
                "AsyncAmdStatusCallbackMethod": "POST",
                "CancelPlaybackOnMachineDetection": false,
                "CancelPlaybackOnDetectMessageEnd": false,
            }),
            "Vonage" => json!({ "machine_detection": "continue" }),
            _ => json!({
                "machine_detection": "true",
                "machine_detection_time": 5000,
                "machine_detection_url": without["hangup_url"],
                "machine_detection_method": "POST",
            }),
        };
        let mut expected = without;
        for (field, asked) in check.as_object().into_iter().flatten() {
            assert_eq!(expected[field], Value::Null, "{provider}, off: {field}");
            assert_ne!(*asked, Value::Null, "{provider}: no address for {field}");
            expected[field] = asked.clone();
        }
        assert_eq!(asked_for(&account, true, true).await?, expected);

        // Nobody picks up an SMS.
        let sms = asked_for(&account, false, false).await?;
        assert_eq!(asked_for(&account, false, true).await?, sms);
        checked.push(provider);
    }
    assert_eq!(checked, ["Telnyx", "Vonage", "Plivo"]);
    Ok(())
}

/// Node knew such a message by its log's ID too, which every provider is told.
#[tokio::test]
async fn a_message_the_provider_gives_no_id_is_known_by_its_log_s() -> TestResult {
    for answer in [
        json!({ "id": "   " }),
        json!({ "id": 42 }),
        json!({ "data": {} }),
        json!([]),
    ] {
        let (_, id) = sms_through(&telnyx()?, Answer::json(200, &answer)).await?;
        assert_eq!(id.as_deref(), Some("log-1"), "{answer}");
    }
    let named = json!({ "id": 42, "data": { "id": " tx-2 " } });
    let (_, id) = sms_through(&telnyx()?, Answer::json(200, &named)).await?;
    assert_eq!(id.as_deref(), Some("tx-2"), "a later field names it");
    Ok(())
}

#[tokio::test]
async fn a_provider_s_refusal_is_a_provider_error_with_its_status() -> TestResult {
    let server = FakeServer::start(vec![Answer::new(401, "invalid credentials")]).await?;
    let error = dispatcher_asking(&server.base)?
        .dispatch(&telnyx()?, "+1555", "hi", false)
        .await
        .err()
        .ok_or("refused")?;
    assert!(matches!(
        &error,
        TelephonyError::Provider { provider, status_code: 401, message }
            if provider == "Telnyx" && message == "Telnyx returned HTTP 401."
    ));
    Ok(())
}

#[tokio::test]
async fn unreachable_provider_is_a_transport_error() -> TestResult {
    let nobody = refused_url().await?;
    let error = dispatcher_asking(&nobody)?
        .dispatch(&telnyx()?, "+1555", "hi", false)
        .await
        .err()
        .ok_or("unreachable")?;
    assert!(matches!(
        &error,
        TelephonyError::NotReached(message)
            if message == "Telnyx: request failed (the connection was refused)."
    ));
    Ok(())
}

#[tokio::test]
async fn a_request_that_cannot_be_built_is_a_configuration_error() -> TestResult {
    let dispatcher = AlternativeTelephonyDispatcher::new();
    let broken = "key\nwith a line break";
    let settings = json!({ "fromNumber": "+15550000000" });
    let telnyx = ready_for_message("Telnyx", settings, &json!({ "apiKey": broken }), true)?;
    let no_address = config(TelephonyProviderKind::SipVoiceGateway, "not a url");
    for (config, is_call) in [
        (telnyx, false),
        (template_at("not a url", false)?, false),
        (template_at("not a url", true)?, true),
        (no_address, true),
    ] {
        let error = dispatcher
            .dispatch(&config, "+1555", "hi", is_call)
            .await
            .err()
            .ok_or("unbuildable")?;
        assert!(
            matches!(error, TelephonyError::Validation(_)),
            "{:?}: {error}",
            config.kind
        );
    }
    Ok(())
}

#[tokio::test]
async fn call_text_is_fitted_longer_than_a_texts() -> TestResult {
    let long = "word ".repeat(1_000);
    for (is_call, expected_longer) in [(false, false), (true, true)] {
        let server = FakeServer::start(vec![Answer::json(200, &json!({}))]).await?;
        loopback_dispatcher()
            .dispatch(
                &template_at(&server.base, is_call)?,
                "+1555",
                &long,
                is_call,
            )
            .await?;
        let sent = server.request(0)?.json()?;
        let text = sent["message"].as_str().unwrap_or_default();
        assert_eq!(
            text == long,
            expected_longer,
            "a call carries 16,384 characters, a text 1,600"
        );
    }
    Ok(())
}

/// OneUptime's own gateway may have no voice for the language of the person it calls, so it is
/// told the same in English, with the question. It takes 3 too, and brings each key to the
/// address that answers it in the language of the call.
#[tokio::test]
async fn the_sip_voice_gateway_is_told_a_call_in_english_too() -> TestResult {
    const SERVER: &str = "https://oneuptime.example.com";
    let write = |translator: ServerTranslator, speaker: Speaker| {
        let language = translator.language();
        let said = format!("{language}: The database is down.");
        let page = "user-notification-log-timeline/call/gather-input/page-1";
        let keys = if speaker.takes_resolve_key {
            "1 or 3"
        } else {
            "1"
        };
        let steps = vec![TwimlStep::Gather {
            action_url: format!("{SERVER}/{page}?token=answers-{language}"),
            num_digits: 1,
            timeout_seconds: 8,
            intro_message: format!("{said} Press {keys}."),
            no_input_message: Some(format!("{language}: Good bye.")),
        }];
        (said, steps)
    };
    let theirs = |language: &str, in_it: &str| {
        json!({
            "message": format!("{language}: The database is down. Press 1 or 3."),
            "keypad": {
                "url": format!("{SERVER}/notification/call/pressed-key/call-1/token-1?token=answers-{language}{in_it}"),
                "times": 2, "waitMs": 8_000, "noKey": format!("{language}: Good bye."),
            },
        })
    };
    for (language, called, sent) in [
        (
            "ja",
            json!("ja"),
            [theirs("ja", "&language=ja"), theirs("en", "")],
        ),
        ("en", json!(null), [theirs("en", ""), json!(null)]),
    ] {
        let server = FakeServer::start(vec![Answer::json(202, &json!({ "ok": true }))]).await?;
        let gateway = config(TelephonyProviderKind::SipVoiceGateway, &server.base);
        let words = CallWords {
            language,
            write: &write,
        };
        let call = words.through(&Sender::Other(Box::new(gateway.clone())));
        let gateway = gateway.for_message(OutgoingMessage {
            is_call: true,
            public_url: SERVER,
            log: Some(("call-1".to_owned(), "token-1")),
            steps: &call.steps,
            language: call.language,
            otherwise: call.otherwise.as_deref(),
            ..OutgoingMessage::default()
        });
        loopback_dispatcher()
            .dispatch(&gateway, "+14155550100", &call.plain, true)
            .await?;
        let told = server.request(0)?.json()?;
        assert_eq!(told["language"], called);
        let theirs = json!({ "message": told["message"], "keypad": told["keypad"] });
        assert_eq!([theirs, told["english"].clone()], sent);
    }
    Ok(())
}

// ---------------------------------------------------------------- Twilio through the dispatcher

#[tokio::test]
async fn twilio_text_through_the_dispatcher_is_twilios_send() -> TestResult {
    let server = FakeServer::start(vec![
        Answer::new(429, ""),
        Answer::json(201, &json!({ "sid": "SM9" })),
    ])
    .await?;
    let mut dispatcher = loopback_dispatcher();
    dispatcher.twilio_retry.max_retry_delay = Duration::from_millis(1);
    let cfg = AlternativeProviderConfig {
        api_key: "AC1".to_owned(),
        ..config(TelephonyProviderKind::Twilio, &server.base)
    };
    let result = dispatcher.dispatch(&cfg, "+1555", "hi", false).await?;
    assert_eq!(result.provider, TelephonyProviderKind::Twilio);
    assert_eq!(result.external_id.as_deref(), Some("SM9"));
    assert_eq!(result.status_code, 201);
    assert_eq!(server.hits(), 2, "the dispatcher's retry policy applies");
    let request = server.request(1)?;
    assert_eq!(request.path, "/2010-04-01/Accounts/AC1/Messages.json");
    assert_eq!(
        request.header("authorization"),
        format!("Basic {}", STANDARD.encode("AC1:secret-1"))
    );
    Ok(())
}

#[tokio::test]
async fn twilio_call_through_the_dispatcher_says_the_message_and_hangs_up() -> TestResult {
    let server = FakeServer::start(vec![Answer::json(201, &json!({ "sid": "CA9" }))]).await?;
    let cfg = AlternativeProviderConfig {
        api_secret: None,
        ..config(TelephonyProviderKind::Twilio, &server.base)
    };
    let result = loopback_dispatcher()
        .dispatch(&cfg, "+1555", "Disk full", true)
        .await?;
    assert_eq!(result.external_id.as_deref(), Some("CA9"));
    let request = server.request(0)?;
    assert!(request
        .form_field("Twiml")
        .ends_with("<Say>Disk full</Say><Hangup/></Response>"));
    // No voicemail callback, so no answering-machine detection, as in Node.
    assert_eq!(request.form_field("MachineDetection"), "");
    assert_eq!(
        request.header("authorization"),
        format!("Basic {}", STANDARD.encode("key-1:"))
    );
    Ok(())
}

// ---------------------------------------------------------------- SMS and call gateway
// The installation's own gateway (call_and_sms_gateway.rs tests the client itself).

fn gateway_config(base: &str) -> AlternativeProviderConfig {
    AlternativeProviderConfig {
        kind: TelephonyProviderKind::Gateway,
        base_url: base.to_owned(),
        api_key: "gateway-secret".to_owned(),
        api_secret: None,
        from: "+15550000000".to_owned(),
        ..AlternativeProviderConfig::default()
    }
}

fn dispatcher() -> AlternativeTelephonyDispatcher {
    let mut dispatcher = loopback_dispatcher();
    dispatcher.gateway_retry_delays = [Duration::from_millis(1), Duration::from_millis(1)];
    dispatcher
}

#[tokio::test]
async fn dispatched_message_is_named_by_its_request_id() -> TestResult {
    // Node GatewaySmsProvider.ts: the provider message id is the request's id, which the
    // gateway's status callbacks name.
    let server = FakeServer::start(vec![Answer::new(202, "")]).await?;
    let result = dispatcher()
        .dispatch(&gateway_config(&server.base), "+1555", "Disk full", false)
        .await?;
    let sent = server.request(0)?.json()?;
    assert_eq!(result.provider, TelephonyProviderKind::Gateway);
    assert_eq!(result.status_code, 202);
    assert_eq!(result.external_id.as_deref(), sent["id"].as_str());
    assert_eq!(sent["event"], "sms");
    assert_eq!(sent["to"], "+1555");
    assert_eq!(sent["message"], "Disk full");
    Ok(())
}

#[tokio::test]
async fn dispatched_call_is_a_call_event() -> TestResult {
    let server = FakeServer::start(vec![Answer::new(200, "")]).await?;
    dispatcher()
        .dispatch(&gateway_config(&server.base), "+1555", "Disk full", true)
        .await?;
    assert_eq!(server.request(0)?.header("x-oneuptime-event"), "call");
    assert_eq!(server.request(0)?.json()?["event"], "call");
    Ok(())
}

#[tokio::test]
async fn undelivered_dispatch_is_a_provider_error_in_nodes_words() -> TestResult {
    let server = FakeServer::start(vec![Answer::new(500, "")]).await?;
    let error = dispatcher()
        .dispatch(&gateway_config(&server.base), "+1555", "hi", false)
        .await
        .err()
        .ok_or("undelivered")?;
    assert!(matches!(
        &error,
        TelephonyError::Provider { provider, status_code: 500, message }
            if provider == "Gateway"
                && message == "Not delivered: the SMS and call gateway answered HTTP 500 (tried 3 times)."
    ));
    Ok(())
}

#[tokio::test]
async fn a_gateway_that_is_not_reached_gave_no_answer() -> TestResult {
    let error = dispatcher()
        .dispatch(&gateway_config(&refused_url().await?), "+1555", "hi", false)
        .await
        .err()
        .ok_or("unreachable")?;
    assert!(matches!(
        &error,
        TelephonyError::Transport(message) if message.contains("could not be reached")
    ));
    Ok(())
}

/// Whichever server a configuration names, the server itself, its private networks and its
/// cloud's metadata are not reached unless the installation allows it.
#[tokio::test]
async fn no_provider_s_server_is_reached_in_the_installations_own_network() -> TestResult {
    let server =
        FakeServer::start(vec![Answer::json(200, &json!({ "id": "should-not-hit" }))]).await?;
    let dispatcher = AlternativeTelephonyDispatcher::new();
    let private = "points to a private network address and is not allowed. Self-hosted instances can allow this by setting ALLOW_PRIVATE_NETWORK_WEBHOOKS or PRIVATE_NETWORK_WEBHOOK_ALLOWLIST.";
    let forbidden = "points to a private, loopback, or link-local address and is not allowed.";
    let no_web_address = "must use http or https protocol.";

    for (url, why) in [
        (server.base.as_str(), forbidden),
        ("http://localhost:8080", forbidden),
        ("http://127.0.0.1:9999", forbidden),
        ("http://[::1]:8080", forbidden),
        ("http://10.0.0.1", private),
        ("http://172.16.0.1:3500", private),
        ("http://192.168.1.1", private),
        ("http://100.64.0.1:3500", private),
        ("http://[fd00::1]:3500", private),
        ("http://169.254.169.254/latest/meta-data/", forbidden),
        (
            "http://metadata.google.internal/computeMetadata/v1/",
            forbidden,
        ),
        ("file:///etc/passwd", no_web_address),
    ] {
        let named = |kind| AlternativeProviderConfig {
            base_url: url.to_owned(),
            ..config(kind, "")
        };
        let gateway = "Not delivered: the URL of the SMS and call gateway is not allowed. Your administrator can see why in the server's log.".to_owned();
        let twilio = format!("Twilio: request failed (Webhook URL {why}).");
        let sip = format!("SIP Voice Gateway: request failed (Webhook URL {why}).");
        let template = if why == no_web_address {
            "HTTP Template: Endpoint URL must be a valid http:// or https:// URL.".to_owned()
        } else {
            format!("HTTP Template: request failed (Webhook URL {why}).")
        };
        for (config, is_call, sentence) in [
            (named(TelephonyProviderKind::Gateway), false, &gateway),
            (named(TelephonyProviderKind::Gateway), true, &gateway),
            (named(TelephonyProviderKind::Twilio), false, &twilio),
            (named(TelephonyProviderKind::Twilio), true, &twilio),
            (named(TelephonyProviderKind::SipVoiceGateway), true, &sip),
            (template_at(url, false)?, false, &template),
            (template_at(url, true)?, true, &template),
        ] {
            let refused = dispatcher
                .dispatch(&config, "+15551112222", "hi", is_call)
                .await;
            assert!(
                matches!(&refused, Err(TelephonyError::Validation(m)) if m == sentence),
                "{:?} at {url}: {refused:?}",
                config.kind
            );
        }
    }
    assert_eq!(server.hits(), 0, "nothing was sent");
    Ok(())
}

#[test]
fn a4_t3_16_the_alternative_voice_providers_ask_for_a_key_in_their_own_words() {
    let gather = AlternativeCallGather {
        num_digits: 1,
        timeout_seconds: 10,
        action_url: Some("https://app.example.test/api/on-call/keypad/tl-1".to_owned()),
        intro_message: Some("Press 1 to acknowledge.".to_owned()),
        no_input_message: Some("No input received. Goodbye.".to_owned()),
    };

    // 1. Plivo <GetInput> XML
    let plivo_steps = vec![
        TwimlStep::Say {
            message: "High priority incident.".to_owned(),
        },
        TwimlStep::Gather {
            action_url: "https://app.example.test/api/on-call/keypad/tl-1".to_owned(),
            num_digits: 1,
            timeout_seconds: 10,
            intro_message: "Press 1 to acknowledge.".to_owned(),
            no_input_message: Some("No input received. Goodbye.".to_owned()),
        },
    ];
    let plivo_xml =
        build_plivo_voice_xml_with_steps(&plivo_steps, None, Some("WOMAN"), Some("en-US"));
    assert!(plivo_xml.contains("<GetInput inputType=\"dtmf\""));
    assert!(plivo_xml.contains("numDigits=\"1\""));
    assert!(plivo_xml.contains("executionTimeout=\"10\""));
    assert!(plivo_xml.contains("action=\"https://app.example.test/api/on-call/keypad/tl-1\""));
    assert!(plivo_xml.contains("Press 1 to acknowledge."));
    assert!(plivo_xml.contains("No input received. Goodbye."));

    // 2. Telnyx <Gather> TeXML
    let telnyx_xml = build_telnyx_texml_with_gather(
        "High priority incident.",
        Some("Polly.Joanna"),
        Some("en-US"),
        Some(&gather),
    );
    assert!(telnyx_xml.contains("<Gather input=\"dtmf\""));
    assert!(telnyx_xml.contains("numDigits=\"1\""));
    assert!(telnyx_xml.contains("timeout=\"10\""));
    assert!(telnyx_xml.contains("finishOnKey=\"\""));
    assert!(telnyx_xml.contains("action=\"https://app.example.test/api/on-call/keypad/tl-1\""));

    // 3. Azure ACS :recognize DTMF payload
    let acs_rec = build_azure_acs_recognize_payload(
        "+15551234567",
        "High priority incident. Press 1 to acknowledge.",
        "en-US-JennyNeural",
        &gather,
    );
    assert_eq!(acs_rec["recognizeInputType"], "dtmf");
    assert_eq!(
        acs_rec["recognizeOptions"]["dtmfOptions"]["maxTonesToCollect"],
        1
    );
    assert_eq!(
        acs_rec["recognizeOptions"]["initialSilenceTimeoutInSeconds"],
        10
    );
    assert_eq!(
        acs_rec["recognizeOptions"]["dtmfOptions"]["interToneTimeoutInSeconds"],
        5
    );

    // 4. Sinch ACE SVAML runMenu DTMF payload
    let sinch_svaml = build_sinch_ace_dtmf_svaml("High priority incident.", Some("en-US"), &gather);
    assert_eq!(sinch_svaml["action"]["name"], "runMenu");
    assert_eq!(sinch_svaml["action"]["menus"][0]["maxDigits"], 1);
    assert_eq!(sinch_svaml["action"]["menus"][0]["timeoutMills"], 10_000);
}
