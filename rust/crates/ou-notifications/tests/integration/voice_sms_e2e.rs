use aws_lc_rs::encoding::AsDer as _;
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{any, delete, get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::Utc;
use hmac::{Hmac, Mac};
use ou_http_kit::{sign_oneuptime_webhook, AllowlistEntry, SsrfPolicy};
use ou_markdown::{MAX_CALL_TWIML_LENGTH, MAX_SMS_LENGTH};
use ou_notifications::project_call_sms_config_to_alternative_config;
use ou_notifications::voice_sms::{
    build_call_and_sms_gateway_payload, build_twiml_for_call, compute_twilio_signature,
    mask_twilio_account_sid, resolve_spoken_voice, rewrite_twilio_public_path,
    verify_gateway_status_callback, verify_plivo_v3_signature, verify_twilio_webhook_signature,
    with_twilio_callback_retry_fragment, AlternativeProviderConfig, AlternativeTelephonyDispatcher,
    AvailableNumberSearch, CallAndSmsGatewayClient, CallAndSmsGatewayEvent, GatewayActionLinks,
    GatewayInLanguage, GatewayPayloadInput, OutgoingMessage, TelephonyProviderKind, TwilioClient,
    TwimlStep,
};
use serde_json::json;
use sha2::Sha256;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use url::Url;

use crate::support::project_config;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn twiml_builder_speech_voices_and_4000_byte_fit() {
    let en = resolve_spoken_voice("en-US", None);
    assert!(en.language.starts_with("en"));
    let es = resolve_spoken_voice("es", None);
    assert!(es.language.starts_with("es"));
    let fr = resolve_spoken_voice("fr", Some("Polly.Celine"));
    assert_eq!(fr.voice, "Polly.Celine");
    let fallback = resolve_spoken_voice("xx-UNKNOWN", None);
    assert_eq!(fallback.language, "en-US");

    let steps = vec![
        TwimlStep::Pause { seconds: 2 },
        TwimlStep::Say {
            message: "Alert <critical> & urgent".to_owned(),
        },
        TwimlStep::Gather {
            action_url: "https://oneuptime.local/gather?a=1&b=2".to_owned(),
            num_digits: 1,
            timeout_seconds: 10,
            intro_message: "Press 1 to acknowledge.".to_owned(),
            no_input_message: Some("No input received.".to_owned()),
        },
        TwimlStep::Dial {
            phone_number: "+15551234567".to_owned(),
            caller_id: Some("+15550001111".to_owned()),
        },
        TwimlStep::Hangup,
    ];
    let xml = build_twiml_for_call(&steps, "en", None);
    assert!(xml.starts_with("<?xml"));
    assert!(xml.contains("<Response>"));
    assert!(xml.contains("&lt;critical&gt; &amp; urgent"));
    // No key ends a prompt early (Node CallKeypad.ts CALL_KEYPAD_FINISH_ON_KEY).
    assert!(xml.contains(r#"finishOnKey="""#));
    assert!(xml.contains("<Dial callerId=\"+15550001111\"><Number>+15551234567</Number></Dial>"));
    assert!(xml.contains("<Hangup/>"));
    assert!(xml.len() <= MAX_CALL_TWIML_LENGTH);

    // Oversized TwiML steps must fit strictly within MAX_CALL_TWIML_LENGTH (4,000)
    let huge_steps = vec![
        TwimlStep::Say {
            message: "A".repeat(8_000),
        },
        TwimlStep::Gather {
            action_url: "https://oneuptime.local/gather".to_owned(),
            num_digits: 1,
            timeout_seconds: 5,
            intro_message: "B".repeat(5_000),
            no_input_message: Some("C".repeat(3_000)),
        },
        TwimlStep::Hangup,
    ];
    let fitted_xml = build_twiml_for_call(&huge_steps, "en", None);
    assert!(
        fitted_xml.len() <= MAX_CALL_TWIML_LENGTH,
        "len={} exceeded {}",
        fitted_xml.len(),
        MAX_CALL_TWIML_LENGTH
    );
    assert!(fitted_xml.ends_with("</Response>"));
}

#[test]
fn twilio_signature_and_plivo_v3_signature() -> TestResult {
    // Twilio URL rewriting, masking, retry fragment & signature verification
    assert_eq!(
        rewrite_twilio_public_path("/api/notification/call/status-callback/tok"),
        "/notification/call/status-callback/tok"
    );
    let fake_sid = format!("{}{}", "AC", "1234567890abcdef1234567890abcd12");
    assert_eq!(mask_twilio_account_sid(&fake_sid), "AC…cd12");
    assert_eq!(
        mask_twilio_account_sid("short"),
        "invalid Twilio account SID"
    );
    assert_eq!(
        with_twilio_callback_retry_fragment("https://example.com/cb"),
        "https://example.com/cb#rc=3&rp=ct,5xx"
    );
    assert_eq!(
        with_twilio_callback_retry_fragment("https://example.com/cb#rc=3&rp=ct,5xx"),
        "https://example.com/cb#rc=3&rp=ct,5xx"
    );

    let auth_token = "twilio-auth-secret";
    let url = "https://oneuptime.example.com/notification/sms/status-callback/secret-tok";
    let params = BTreeMap::from([
        ("MessageSid".to_owned(), vec!["SM123".to_owned()]),
        ("MessageStatus".to_owned(), vec!["delivered".to_owned()]),
    ]);
    let sig = compute_twilio_signature(auth_token, url, &params);
    assert!(verify_twilio_webhook_signature(
        auth_token,
        &sig,
        &[
            "https://oneuptime.example.com/api/notification/sms/status-callback/secret-tok"
                .to_owned(),
            url.to_owned()
        ],
        &params,
        Some("secret-tok"),
        Some("secret-tok"),
    ));
    // Wrong URL token fails dual-lock!
    assert!(!verify_twilio_webhook_signature(
        auth_token,
        &sig,
        &[url.to_owned()],
        &params,
        Some("secret-tok"),
        Some("wrong-tok"),
    ));
    // Wrong signature fails!
    assert!(!verify_twilio_webhook_signature(
        auth_token,
        "bad-sig",
        &[url.to_owned()],
        &params,
        None,
        None,
    ));

    // Plivo v3 signature verification: HMAC-SHA256 of "{url}.{nonce}" (Node PlivoWebhookSignature.ts)
    let plivo_token = "plivo-auth-token";
    let plivo_url = "https://oneuptime.example.com/plivo/cb";
    let nonce = "nonce-12345";
    let mut mac = Hmac::<Sha256>::new_from_slice(plivo_token.as_bytes())?;
    mac.update(format!("{plivo_url}.{nonce}").as_bytes());
    let plivo_sig = STANDARD.encode(mac.finalize().into_bytes());
    assert!(verify_plivo_v3_signature(
        plivo_token,
        plivo_url,
        &BTreeMap::new(),
        nonce,
        &plivo_sig
    ));
    assert!(!verify_plivo_v3_signature(
        plivo_token,
        plivo_url,
        &BTreeMap::new(),
        nonce,
        "wrong"
    ));
    Ok(())
}

#[tokio::test]
async fn twilio_client_sms_call_and_phone_number_lifecycle() -> TestResult {
    let app =
        Router::new()
            .route(
                "/2010-04-01/Accounts/{sid}/Messages.json",
                post(|body: Bytes| async move {
                    let form: BTreeMap<String, String> = url::form_urlencoded::parse(&body)
                        .map(|(k, v)| (k.into_owned(), v.into_owned()))
                        .collect();
                    let sms_body = form.get("Body").cloned().unwrap_or_default();
                    assert!(sms_body.chars().count() <= MAX_SMS_LENGTH);
                    (StatusCode::CREATED, Json(json!({ "sid": "SM999" })))
                }),
            )
            .route(
                "/2010-04-01/Accounts/{sid}/Calls.json",
                post(|body: Bytes| async move {
                    let form: BTreeMap<String, String> = url::form_urlencoded::parse(&body)
                        .map(|(k, v)| (k.into_owned(), v.into_owned()))
                        .collect();
                    assert_eq!(
                        form.get("MachineDetection").map(String::as_str),
                        Some("DetectMessageEnd")
                    );
                    assert!(form
                        .get("StatusCallback")
                        .is_some_and(|u| u.ends_with("#rc=3&rp=ct,5xx")));
                    (StatusCode::CREATED, Json(json!({ "sid": "CA999" })))
                }),
            )
            .route(
                "/2010-04-01/Accounts/{sid}/AvailablePhoneNumbers/{country}/Local.json",
                get(|| async {
                    Json(json!({
                        "available_phone_numbers": [{
                            "phone_number": "+14155550101",
                            "friendly_name": "(415) 555-0101",
                            "iso_country": "US",
                            "locality": "San Francisco",
                            "region": "CA"
                        }]
                    }))
                }),
            )
            .route(
                "/2010-04-01/Accounts/{sid}/IncomingPhoneNumbers.json",
                post(|| async {
                    (
                        StatusCode::CREATED,
                        Json(json!({
                            "sid": "PN123",
                            "phone_number": "+14155550101",
                            "friendly_name": "OneUptime On-Call"
                        })),
                    )
                }),
            )
            .route(
                "/2010-04-01/Accounts/{sid}/IncomingPhoneNumbers/{pn_json}",
                delete(
                    |axum::extract::Path((_sid, pn_json)): axum::extract::Path<(
                        String,
                        String,
                    )>| async move {
                        if pn_json.starts_with("PN_GONE") {
                            StatusCode::NOT_FOUND
                        } else if pn_json.starts_with("PN_ERR") {
                            StatusCode::INTERNAL_SERVER_ERROR
                        } else {
                            StatusCode::NO_CONTENT
                        }
                    },
                ),
            );

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let fake_sid = format!("{}{}", "AC", "1234567890abcdef1234567890abcd12");
    let twilio = TwilioClient::new(
        &fake_sid,
        "auth-token",
        "+15550001111",
        Some(format!("http://{addr}")),
    );

    let sms_sid = twilio
        .send_sms(
            "+15552223333",
            &"X".repeat(2_500),
            Some("https://oneuptime.local/sms/cb"),
        )
        .await?;
    assert_eq!(sms_sid, "SM999");

    let call_sid = twilio
        .make_call(
            "+15552223333",
            &[TwimlStep::Say {
                message: "Wake up!".to_owned(),
            }],
            "en",
            None,
            Some("https://oneuptime.local/call/cb"),
            Some("https://oneuptime.local/call/amd"),
        )
        .await?;
    assert_eq!(call_sid, "CA999");

    let avail = twilio
        .search_available_numbers(&AvailableNumberSearch {
            country_code: "US",
            area_code: Some("415"),
            contains: None,
            limit: 10,
        })
        .await?;
    assert_eq!(avail.len(), 1);
    assert_eq!(avail[0].phone_number, "+14155550101");

    let bought = twilio
        .purchase_number("+14155550101", "https://oneuptime.local/incoming")
        .await?;
    assert_eq!(bought.sid, "PN123");

    // 204 -> Ok(true), 404 -> Ok(false) idempotent release, 500 -> Err
    assert!(twilio.release_number("PN123").await?);
    assert!(!twilio.release_number("PN_GONE").await?);
    assert!(twilio.release_number("PN_ERR").await.is_err());
    Ok(())
}

#[tokio::test]
async fn call_and_sms_gateway_retries_signing_and_all_ten_alternative_providers() -> TestResult {
    let gw_hits = Arc::new(AtomicUsize::new(0));
    let gh = Arc::clone(&gw_hits);
    let secret = "gw-secret-key";

    let app = Router::new()
        .route(
            "/gateway",
            post(move |headers: HeaderMap, body: Bytes| {
                let h = Arc::clone(&gh);
                async move {
                    let sig = headers
                        .get("x-oneuptime-signature")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    assert_eq!(sig, sign_oneuptime_webhook(secret, &body));
                    let n = h.fetch_add(1, Ordering::SeqCst);
                    if n < 2 {
                        (
                            StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({ "error": "retry" })),
                        )
                    } else {
                        (StatusCode::OK, Json(json!({ "id": "gw-ok-1" })))
                    }
                }
            }),
        )
        .route(
            "/gateway-400",
            post(|| async { (StatusCode::BAD_REQUEST, Json(json!({ "error": "bad" }))) }),
        )
        .fallback(any(|| async {
            (
                StatusCode::OK,
                Json(json!({
                    "id": "alt-id-1",
                    "MessageId": "aws-id-1",
                    "message_uuid": "plivo-1",
                    "data": { "id": "telnyx-1" },
                    "messages": [{ "message-id": "vonage-1", "status": "0" }]
                })),
            )
        }));

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base = format!("http://{addr}");

    let payload = build_call_and_sms_gateway_payload(&GatewayPayloadInput {
        event: CallAndSmsGatewayEvent::Call,
        id: "msg-1".to_owned(),
        sent_at: Utc::now(),
        to: Some("+15551112222".to_owned()),
        message: "Server down!".to_owned(),
        is_sensitive: false,
        project: Some(("proj-1".to_owned(), "Prod".to_owned())),
        actions: Some(GatewayActionLinks {
            acknowledge: "https://oneuptime.local/ack".to_owned(),
            resolve: "https://oneuptime.local/res".to_owned(),
            escalate: "https://oneuptime.local/esc".to_owned(),
        }),
        in_language: Some(GatewayInLanguage {
            language: "es".to_owned(),
            message: "Servidor caido!".to_owned(),
        }),
        status_callback_url: Some("https://oneuptime.local/gw/cb/tok1".to_owned()),
    });
    assert_eq!(payload["version"], 1);
    assert_eq!(payload["event"], "call");
    assert_eq!(payload["inLanguage"]["language"], "es");

    let mut gw = CallAndSmsGatewayClient::new(format!("{base}/gateway"), secret);
    gw.retry_delays = [Duration::from_millis(1), Duration::from_millis(1)];
    let outcome = gw.send(CallAndSmsGatewayEvent::Call, &payload).await;
    assert!(outcome.delivered);
    assert_eq!(outcome.attempts, 3);
    assert_eq!(gw_hits.load(Ordering::SeqCst), 3);

    // 400 is NOT retried
    let mut gw_bad = CallAndSmsGatewayClient::new(format!("{base}/gateway-400"), secret);
    gw_bad.retry_delays = [Duration::from_millis(1), Duration::from_millis(1)];
    let bad_out = gw_bad.send(CallAndSmsGatewayEvent::Sms, &payload).await;
    assert!(!bad_out.delivered);
    assert_eq!(bad_out.attempts, 1);

    // Dual-lock status callback verification
    let cb_body = br#"{"status":"delivered"}"#;
    let cb_sig = sign_oneuptime_webhook(secret, cb_body);
    assert!(verify_gateway_status_callback(
        secret, &cb_sig, cb_body, "tok-1", "tok-1"
    ));
    assert!(!verify_gateway_status_callback(
        secret, &cb_sig, cb_body, "tok-1", "tok-bad"
    ));
    assert!(!verify_gateway_status_callback(
        secret,
        "sha256=deadbeef",
        cb_body,
        "tok-1",
        "tok-1"
    ));

    // Every other provider, with what a project saves for it: an SMS and, where it makes them, a call.
    let dispatcher = AlternativeTelephonyDispatcher::new()
        .with_ssrf_policy(SsrfPolicy {
            allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
            ..SsrfPolicy::default()
        })
        .asking_instead(Url::parse(&base)?);
    let vonage_rsa = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let vonage_pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----",
        STANDARD.encode(vonage_rsa.as_der()?.as_ref())
    );
    let b64_secret = STANDARD.encode("azure-secret-bytes-32bytes-padded");
    let from = "+15550001111";
    let aws =
        json!({ "region": "us-east-1", "accessKeyId": "AKIDEXAMPLE", "originationIdentity": from });
    let aws_secrets = json!({ "secretAccessKey": "aws-secret" });
    let sms_only = [false].as_slice();
    let calls_only = [true].as_slice();
    let both = [false, true].as_slice();
    for (provider, settings, secrets, channels) in [
        (
            "Gateway",
            json!({ "url": format!("{base}/gateway") }),
            json!({ "secret": secret }),
            sms_only,
        ),
        (
            "HTTP Template",
            json!({
                "url": "https://sms.example.com/custom",
                "bodyTemplate": r#"{"recipient":"{{to}}","text":"{{message}}","sender":"{{from}}"}"#,
            }),
            json!({}),
            both,
        ),
        (
            "AWS End User Messaging",
            aws.clone(),
            aws_secrets.clone(),
            both,
        ),
        ("Amazon SNS", aws, aws_secrets, sms_only),
        (
            "Telnyx",
            json!({ "fromNumber": from, "texmlApplicationId": "app-1" }),
            json!({ "apiKey": "telnyx-key" }),
            both,
        ),
        (
            "Vonage",
            json!({ "fromNumber": from, "apiKey": "key-1", "applicationId": "app-1" }),
            json!({ "apiSecret": "vonage-secret", "privateKey": vonage_pem }),
            both,
        ),
        (
            "Plivo",
            json!({ "fromNumber": from, "authId": "MA1" }),
            json!({ "authToken": "plivo-token" }),
            both,
        ),
        (
            "Azure Communication Services",
            json!({ "fromNumber": from, "endpoint": "https://acme.communication.azure.com" }),
            json!({ "accessKey": b64_secret.clone() }),
            both,
        ),
        (
            "Sinch",
            json!({ "fromNumber": from, "servicePlanId": "plan-1", "applicationKey": "key-1" }),
            json!({ "apiToken": "sinch-token", "applicationSecret": b64_secret }),
            both,
        ),
        (
            "SIP Voice Gateway",
            json!({ "fromNumber": from, "gatewayUrl": "https://sip.example.com" }),
            json!({ "gatewaySecret": secret }),
            calls_only,
        ),
    ] {
        for is_call in channels {
            let saved = project_config(provider, settings.clone(), &secrets);
            let config = project_call_sms_config_to_alternative_config(&saved)
                .ok_or(provider)?
                .for_message(OutgoingMessage {
                    is_call: *is_call,
                    public_url: "https://oneuptime.example.com",
                    log: Some(("log-1".to_owned(), "token-1")),
                    ..OutgoingMessage::default()
                });
            let res = dispatcher
                .dispatch(&config, "+15552223333", "Incident triggered", *is_call)
                .await
                .map_err(|error| format!("{provider}, call {is_call}: {error}"))?;
            assert_eq!(res.provider, config.kind);
            assert_eq!(res.status_code, 200, "{provider}");
            assert!(res.external_id.is_some(), "{provider}");
        }
    }

    // Twilio through AlternativeTelephonyDispatcher delegates to TwilioClient for both SMS & Call
    for is_call in [false, true] {
        let twilio_res = dispatcher
            .dispatch(
                &AlternativeProviderConfig {
                    kind: TelephonyProviderKind::Twilio,
                    base_url: base.clone(),
                    api_key: "AC123".to_owned(),
                    api_secret: Some("tok".to_owned()),
                    from: "+15550001111".to_owned(),
                    ..AlternativeProviderConfig::default()
                },
                "+15552223333",
                "hi",
                is_call,
            )
            .await?;
        assert_eq!(twilio_res.provider, TelephonyProviderKind::Twilio);
        assert_eq!(twilio_res.status_code, 201);
    }

    // Unreachable Twilio upstream propagates transport error
    let twilio_err = dispatcher
        .dispatch(
            &AlternativeProviderConfig {
                kind: TelephonyProviderKind::Twilio,
                base_url: "http://127.0.0.1:1".to_owned(),
                api_key: "AC123".to_owned(),
                api_secret: Some("tok".to_owned()),
                from: "+15550001111".to_owned(),
                ..AlternativeProviderConfig::default()
            },
            "+15552223333",
            "hi",
            false,
        )
        .await;
    assert!(twilio_err.is_err());
    Ok(())
}
