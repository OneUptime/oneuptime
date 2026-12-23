//! Texts and calls through the alternative telephony providers, against a local fake
//! provider: the request each one is sent, how it authenticates, and the ID of the
//! message or call read from its answer as Node's `Providers/*` read it.
use crate::support::{refused_url, Answer, Captured, FakeServer, TestResult};
use aws_lc_rs::encoding::AsDer as _;
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use hmac::{Hmac, Mac};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::{
    build_azure_acs_recognize_payload, build_plivo_voice_xml_with_steps,
    build_sinch_ace_dtmf_svaml, build_telnyx_texml_with_gather, verify_sip_voice_gateway_signature,
    AlternativeCallGather, AlternativeProviderConfig, AlternativeTelephonyDispatcher,
    TelephonyError, TelephonyProviderKind, TwimlStep,
};
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};
use std::time::Duration;

fn test_rsa_private_key_pem() -> Result<String, Box<dyn std::error::Error>> {
    let key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let der = key.as_der()?;
    let b64 = STANDARD.encode(der.as_ref());
    Ok(format!(
        "-----BEGIN PRIVATE KEY-----\n{b64}\n-----END PRIVATE KEY-----"
    ))
}

fn config(kind: TelephonyProviderKind, base: &str) -> AlternativeProviderConfig {
    AlternativeProviderConfig {
        kind,
        base_url: format!("{base}/"),
        api_key: "key-1".to_owned(),
        api_secret: Some("secret-1".to_owned()),
        from: "+15550000000".to_owned(),
        region_or_plan: None,
        body_template: None,
        status_callback_url: None,
        answer_url: None,
        voice: None,
        locale: None,
        use_tls: false,
        ..AlternativeProviderConfig::default()
    }
}

fn loopback_dispatcher() -> AlternativeTelephonyDispatcher {
    AlternativeTelephonyDispatcher::new().with_ssrf_policy(SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    })
}

/// Dispatches through a fake provider answering `answer`; the request it got and the
/// ID read from the answer.
async fn dispatch_with(
    cfg_for: impl FnOnce(&str) -> AlternativeProviderConfig,
    is_call: bool,
    answer: Answer,
) -> Result<(Captured, Option<String>), Box<dyn std::error::Error>> {
    let server = FakeServer::start(vec![answer]).await?;
    let cfg = cfg_for(&server.base);
    let result = loopback_dispatcher()
        .dispatch(&cfg, "+15551112222", "Disk full on db-1", is_call)
        .await?;
    assert_eq!(result.provider, cfg.kind);
    assert_eq!(result.status_code, 200);
    Ok((server.request(0)?, result.external_id))
}

async fn dispatch_to(
    kind: TelephonyProviderKind,
    is_call: bool,
    answer: Value,
) -> Result<(Captured, Option<String>), Box<dyn std::error::Error>> {
    dispatch_with(
        |base| config(kind, base),
        is_call,
        Answer::json(200, &answer),
    )
    .await
}

// ---------------------------------------------------------------- HTTP template

#[tokio::test]
async fn http_template_fills_in_json_escaped_values() -> TestResult {
    let (request, id) = dispatch_with(
        |base| AlternativeProviderConfig {
            body_template: Some(
                r#"{"phone":"{{to}}","text":"{{message}}","sender":"{{from}}"}"#.to_owned(),
            ),
            from: "Ops \"Team\"".to_owned(),
            ..config(TelephonyProviderKind::HttpTemplate, base)
        },
        false,
        Answer::json(200, &json!({ "id": " tpl-1 " })),
    )
    .await?;
    assert_eq!(request.path, "/");
    assert_eq!(request.header("authorization"), "Bearer key-1");
    assert_eq!(
        request.json()?,
        json!({ "phone": "+15551112222", "text": "Disk full on db-1", "sender": "Ops \"Team\"" })
    );
    assert_eq!(id.as_deref(), Some("tpl-1"));
    Ok(())
}

#[tokio::test]
async fn http_template_has_a_default_body_and_needs_no_key() -> TestResult {
    let (request, id) = dispatch_with(
        |base| AlternativeProviderConfig {
            api_key: String::new(),
            ..config(TelephonyProviderKind::HttpTemplate, base)
        },
        false,
        Answer::new(200, "queued"),
    )
    .await?;
    assert_eq!(
        request.json()?,
        json!({ "to": "+15551112222", "from": "+15550000000", "message": "Disk full on db-1" })
    );
    assert_eq!(request.header("authorization"), "");
    assert_eq!(id, None, "an answer that is not JSON names nothing");
    Ok(())
}

// ---------------------------------------------------------------- AWS

#[tokio::test]
async fn aws_end_user_messaging_text_is_a_signed_send_text_message() -> TestResult {
    let (request, id) = dispatch_to(
        TelephonyProviderKind::AwsEndUserMessaging,
        false,
        json!({ "MessageId": "aws-msg-1" }),
    )
    .await?;
    assert_eq!(request.path, "/");
    assert_eq!(
        request.header("x-amz-target"),
        "PinpointSMSVoiceV2.SendTextMessage"
    );
    assert_eq!(request.header("content-type"), "application/x-amz-json-1.0");
    assert!(request
        .header("authorization")
        .starts_with("AWS4-HMAC-SHA256 Credential=key-1/"));
    assert!(request
        .header("authorization")
        .contains("/us-east-1/sms-voice/aws4_request"));
    assert_eq!(
        request.json()?,
        json!({
            "DestinationPhoneNumber": "+15551112222",
            "OriginationIdentity": "+15550000000",
            "MessageBody": "Disk full on db-1",
            "MessageType": "TRANSACTIONAL"
        })
    );
    assert_eq!(id.as_deref(), Some("aws-msg-1"));
    Ok(())
}

#[tokio::test]
async fn aws_end_user_messaging_call_is_a_send_voice_message_in_its_region() -> TestResult {
    let (request, _) = dispatch_with(
        |base| AlternativeProviderConfig {
            region_or_plan: Some("eu-west-1".to_owned()),
            ..config(TelephonyProviderKind::AwsEndUserMessaging, base)
        },
        true,
        Answer::json(200, &json!({})),
    )
    .await?;
    assert_eq!(
        request.header("x-amz-target"),
        "PinpointSMSVoiceV2.SendVoiceMessage"
    );
    assert!(request
        .header("authorization")
        .contains("/eu-west-1/sms-voice/"));
    Ok(())
}

#[tokio::test]
async fn amazon_sns_text_is_a_signed_publish() -> TestResult {
    let (request, id) = dispatch_to(
        TelephonyProviderKind::AmazonSns,
        false,
        json!({ "MessageId": "sns-1" }),
    )
    .await?;
    assert_eq!(
        request.header("content-type"),
        "application/x-www-form-urlencoded"
    );
    assert!(request
        .header("authorization")
        .contains("/us-east-1/sns/aws4_request"));
    assert_eq!(
        request.form(),
        vec![
            ("Action".to_owned(), "Publish".to_owned()),
            ("PhoneNumber".to_owned(), "+15551112222".to_owned()),
            ("Message".to_owned(), "Disk full on db-1".to_owned()),
        ]
    );
    assert_eq!(id.as_deref(), Some("sns-1"));
    Ok(())
}

#[tokio::test]
async fn aws_request_that_cannot_be_signed_is_refused_before_sending() -> TestResult {
    for kind in [
        TelephonyProviderKind::AwsEndUserMessaging,
        TelephonyProviderKind::AmazonSns,
    ] {
        let cfg = AlternativeProviderConfig {
            base_url: "not a url".to_owned(),
            ..config(kind, "")
        };
        let error = AlternativeTelephonyDispatcher::new()
            .dispatch(&cfg, "+1555", "hi", false)
            .await
            .err()
            .ok_or("unsigned")?;
        assert!(matches!(error, TelephonyError::Validation(_)), "{kind:?}");
    }
    Ok(())
}

// ---------------------------------------------------------------- Telnyx

#[tokio::test]
async fn telnyx_text_names_its_message_by_data_id() -> TestResult {
    let (request, id) = dispatch_to(
        TelephonyProviderKind::Telnyx,
        false,
        json!({ "data": { "id": "tx-msg-1" } }),
    )
    .await?;
    assert_eq!(request.path, "/v2/messages");
    assert_eq!(request.header("authorization"), "Bearer key-1");
    assert_eq!(
        request.json()?,
        json!({ "to": "+15551112222", "from": "+15550000000", "text": "Disk full on db-1" })
    );
    assert_eq!(id.as_deref(), Some("tx-msg-1"));
    Ok(())
}

#[tokio::test]
async fn telnyx_call_uses_texml_endpoint_and_names_call_by_call_sid() -> TestResult {
    let (request, id) = dispatch_with(
        |base| AlternativeProviderConfig {
            region_or_plan: Some("app-7".to_owned()),
            status_callback_url: Some("https://oneuptime.example/cb".to_owned()),
            ..config(TelephonyProviderKind::Telnyx, base)
        },
        true,
        Answer::json(200, &json!({ "data": { "call_sid": "v3:call-1" } })),
    )
    .await?;
    assert_eq!(request.path, "/v2/texml/calls/app-7");
    let body = request.json()?;
    assert_eq!(body["To"], "+15551112222");
    assert_eq!(body["From"], "+15550000000");
    assert!(body["Texml"]
        .as_str()
        .is_some_and(|xml| xml.contains("<Say>Disk full on db-1</Say><Hangup/>")));
    assert_eq!(body["StatusCallback"], "https://oneuptime.example/cb");
    assert_eq!(id.as_deref(), Some("v3:call-1"));
    Ok(())
}

#[tokio::test]
async fn telnyx_call_requires_texml_application_id() -> TestResult {
    let server = FakeServer::start(vec![]).await?;
    let cfg = config(TelephonyProviderKind::Telnyx, &server.base);
    let err = loopback_dispatcher()
        .dispatch(&cfg, "+15551112222", "hi", true)
        .await
        .err()
        .ok_or("expected validation error")?;
    assert!(matches!(err, TelephonyError::Validation(_)));
    Ok(())
}

// ---------------------------------------------------------------- Vonage

#[tokio::test]
async fn vonage_text_names_its_message_by_message_id() -> TestResult {
    let (request, id) = dispatch_to(
        TelephonyProviderKind::Vonage,
        false,
        json!({ "message-count": "1", "messages": [{ "message-id": "vg-msg-1", "status": "0" }] }),
    )
    .await?;
    assert_eq!(request.path, "/sms/json");
    assert_eq!(
        request.json()?,
        json!({
            "api_key": "key-1",
            "api_secret": "secret-1",
            "to": "15551112222",
            "from": "15550000000",
            "text": "Disk full on db-1"
        })
    );
    assert_eq!(id.as_deref(), Some("vg-msg-1"));
    Ok(())
}

#[tokio::test]
async fn vonage_text_without_a_secret_sends_an_empty_one() -> TestResult {
    let (request, _) = dispatch_with(
        |base| AlternativeProviderConfig {
            api_secret: None,
            ..config(TelephonyProviderKind::Vonage, base)
        },
        false,
        Answer::json(200, &json!({})),
    )
    .await?;
    assert_eq!(request.json()?["api_secret"], "");
    Ok(())
}

#[tokio::test]
async fn vonage_call_signs_rs256_application_jwt_and_talks() -> TestResult {
    let pem = test_rsa_private_key_pem()?;
    let (request, id) = dispatch_with(
        |base| AlternativeProviderConfig {
            api_key: "app-vonage-1".to_owned(),
            api_secret: Some(pem),
            ..config(TelephonyProviderKind::Vonage, base)
        },
        true,
        Answer::json(200, &json!({ "uuid": "vg-call-1", "status": "started" })),
    )
    .await?;
    assert_eq!(request.path, "/v1/calls");
    let auth = request.header("authorization");
    let jwt = auth
        .strip_prefix("Bearer ")
        .ok_or("expected Bearer RS256 JWT")?;
    let parts: Vec<&str> = jwt.split('.').collect();
    assert_eq!(parts.len(), 3, "expected 3-segment RS256 JWT");
    let header_json: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[0])?)?;
    assert_eq!(header_json["alg"], "RS256");
    let claims_json: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[1])?)?;
    assert_eq!(claims_json["application_id"], "app-vonage-1");
    assert_eq!(
        request.json()?,
        json!({
            "to": [{ "type": "phone", "number": "15551112222" }],
            "from": { "type": "phone", "number": "15550000000" },
            "ncco": [{ "action": "talk", "text": "Disk full on db-1", "bargeIn": false }]
        })
    );
    assert_eq!(id.as_deref(), Some("vg-call-1"));
    Ok(())
}

// ---------------------------------------------------------------- Plivo

#[tokio::test]
async fn plivo_text_names_its_message_by_the_first_message_uuid() -> TestResult {
    // Plivo answers `message_uuid` as a list (Node PlivoSmsProvider.ts reads its first).
    let (request, id) = dispatch_to(
        TelephonyProviderKind::Plivo,
        false,
        json!({ "api_id": "a", "message": "message(s) queued", "message_uuid": ["pl-msg-1"] }),
    )
    .await?;
    assert_eq!(request.path, "/v1/Account/key-1/Message/");
    assert_eq!(
        request.header("authorization"),
        format!("Basic {}", STANDARD.encode("key-1:secret-1"))
    );
    assert_eq!(
        request.json()?,
        json!({ "dst": "+15551112222", "src": "+15550000000", "text": "Disk full on db-1" })
    );
    assert_eq!(id.as_deref(), Some("pl-msg-1"));
    Ok(())
}

#[tokio::test]
async fn plivo_call_sends_answer_url_without_invalid_text_field_and_names_call() -> TestResult {
    let (request, id) = dispatch_with(
        |base| AlternativeProviderConfig {
            answer_url: Some(
                "https://oneuptime.example/notification/call/plivo-answer/1".to_owned(),
            ),
            status_callback_url: Some(
                "https://oneuptime.example/notification/call/plivo-cb/1".to_owned(),
            ),
            ..config(TelephonyProviderKind::Plivo, base)
        },
        true,
        Answer::json(200, &json!({ "request_uuid": "pl-call-1" })),
    )
    .await?;
    assert_eq!(request.path, "/v1/Account/key-1/Call/");
    let body = request.json()?;
    assert_eq!(
        body["answer_url"],
        "https://oneuptime.example/notification/call/plivo-answer/1"
    );
    assert_eq!(body["answer_method"], "POST");
    assert_eq!(
        body["hangup_url"],
        "https://oneuptime.example/notification/call/plivo-cb/1"
    );
    assert!(
        body.get("text").is_none(),
        "Plivo /Call/ does not accept a text field"
    );
    assert_eq!(id.as_deref(), Some("pl-call-1"));
    let (_, listed) = dispatch_with(
        |base| AlternativeProviderConfig {
            answer_url: Some("https://oneuptime.example/answer".to_owned()),
            ..config(TelephonyProviderKind::Plivo, base)
        },
        true,
        Answer::json(200, &json!({ "request_uuid": ["pl-call-2"] })),
    )
    .await?;
    assert_eq!(listed.as_deref(), Some("pl-call-2"));
    Ok(())
}

#[tokio::test]
async fn plivo_account_cannot_leave_its_path_segment() -> TestResult {
    let (request, _) = dispatch_with(
        |base| AlternativeProviderConfig {
            api_key: "MA1/../x".to_owned(),
            ..config(TelephonyProviderKind::Plivo, base)
        },
        false,
        Answer::json(200, &json!({})),
    )
    .await?;
    assert_eq!(request.path, "/v1/Account/MA1%2F%2E%2E%2Fx/Message/");
    Ok(())
}

// ---------------------------------------------------------------- Azure Communication Services

const AZURE_KEY: &str = "c2VjcmV0LWFjY2Vzcy1rZXktYnl0ZXM=";

fn azure_signature(request: &Captured, host: &str) -> Result<String, Box<dyn std::error::Error>> {
    let path_and_query = format!(
        "{}?{}",
        request.path,
        request.query.as_deref().unwrap_or_default()
    );
    let string_to_sign = format!(
        "POST\n{path_and_query}\n{};{host};{}",
        request.header("x-ms-date"),
        request.header("x-ms-content-sha256")
    );
    let mut mac = Hmac::<Sha256>::new_from_slice(&STANDARD.decode(AZURE_KEY)?)?;
    mac.update(string_to_sign.as_bytes());
    Ok(STANDARD.encode(mac.finalize().into_bytes()))
}

#[tokio::test]
async fn azure_text_is_signed_with_the_access_key_never_sent() -> TestResult {
    // The access key itself went out as the Authorization header, which Azure refused.
    let server = FakeServer::start(vec![Answer::json(
        202,
        &json!({ "value": [{ "to": "+15551112222", "messageId": "az-msg-1" }] }),
    )])
    .await?;
    let cfg = AlternativeProviderConfig {
        api_key: AZURE_KEY.to_owned(),
        ..config(TelephonyProviderKind::AzureAcs, &server.base)
    };
    let result = loopback_dispatcher()
        .dispatch(&cfg, "+15551112222", "Disk full on db-1", false)
        .await?;
    assert_eq!(result.external_id.as_deref(), Some("az-msg-1"));
    let request = server.request(0)?;
    assert_eq!(request.path, "/sms");
    assert_eq!(request.query.as_deref(), Some("api-version=2021-03-07"));
    assert_eq!(
        request.header("x-ms-content-sha256"),
        STANDARD.encode(Sha256::digest(&request.body))
    );
    assert!(chrono::DateTime::parse_from_rfc2822(request.header("x-ms-date")).is_ok());
    let host = server.base.trim_start_matches("http://");
    assert_eq!(
        request.header("authorization"),
        format!(
            "HMAC-SHA256 SignedHeaders=x-ms-date;host;x-ms-content-sha256&Signature={}",
            azure_signature(&request, host)?
        )
    );
    assert!(request
        .headers
        .values()
        .all(|v| !String::from_utf8_lossy(v.as_bytes()).contains(AZURE_KEY)));
    let body = request.json()?;
    assert_eq!(body["from"], "+15550000000");
    assert_eq!(body["message"], "Disk full on db-1");
    assert_eq!(body["smsRecipients"][0]["to"], "+15551112222");
    assert!(body["smsRecipients"][0]["repeatabilityRequestId"].is_string());
    assert_eq!(body["smsSendOptions"]["enableDeliveryReport"], true);
    Ok(())
}

#[tokio::test]
async fn azure_call_sends_callback_uri_without_message_and_names_call_connection_id() -> TestResult
{
    let (request, id) = dispatch_with(
        |base| AlternativeProviderConfig {
            api_key: AZURE_KEY.to_owned(),
            status_callback_url: Some("https://oneuptime.example/acs-events".to_owned()),
            ..config(TelephonyProviderKind::AzureAcs, base)
        },
        true,
        Answer::json(200, &json!({ "callConnectionId": "az-call-1" })),
    )
    .await?;
    assert_eq!(request.path, "/calling/callConnections");
    assert_eq!(request.query.as_deref(), Some("api-version=2024-04-15"));
    assert_eq!(
        request.json()?,
        json!({
            "targets": [{ "kind": "phoneNumber", "phoneNumber": { "value": "+15551112222" } }],
            "sourceCallerIdNumber": { "value": "+15550000000" },
            "callbackUri": "https://oneuptime.example/acs-events"
        })
    );
    assert_eq!(id.as_deref(), Some("az-call-1"));
    Ok(())
}

#[tokio::test]
async fn azure_needs_a_base64_access_key_and_a_url() -> TestResult {
    let dispatcher = AlternativeTelephonyDispatcher::new();
    let not_base64 = config(TelephonyProviderKind::AzureAcs, "https://acs.example");
    let error = dispatcher
        .dispatch(&not_base64, "+1555", "hi", false)
        .await
        .err()
        .ok_or("not base64")?;
    assert!(matches!(&error, TelephonyError::Validation(m) if m.contains("base64")));
    let no_url = AlternativeProviderConfig {
        api_key: AZURE_KEY.to_owned(),
        base_url: "acs.example".to_owned(),
        ..not_base64
    };
    let error = dispatcher
        .dispatch(&no_url, "+1555", "hi", false)
        .await
        .err()
        .ok_or("no url")?;
    assert!(matches!(&error, TelephonyError::Validation(m) if m.contains("URL")));
    Ok(())
}

// ---------------------------------------------------------------- Sinch and SIP

#[tokio::test]
async fn sinch_text_is_a_batch_of_its_service_plan() -> TestResult {
    let (request, id) = dispatch_with(
        |base| AlternativeProviderConfig {
            region_or_plan: Some("plan-9".to_owned()),
            ..config(TelephonyProviderKind::Sinch, base)
        },
        false,
        Answer::json(200, &json!({ "id": "sn-batch-1" })),
    )
    .await?;
    assert_eq!(request.path, "/xms/v1/plan-9/batches");
    assert_eq!(request.header("authorization"), "Bearer key-1");
    assert_eq!(
        request.json()?,
        json!({ "from": "+15550000000", "to": ["+15551112222"], "body": "Disk full on db-1" })
    );
    assert_eq!(id.as_deref(), Some("sn-batch-1"));
    Ok(())
}

#[tokio::test]
async fn sinch_call_signs_application_hmac_and_is_a_tts_callout() -> TestResult {
    let (request, id) = dispatch_with(
        |base| AlternativeProviderConfig {
            api_key: "app-key-sinch".to_owned(),
            api_secret: Some(AZURE_KEY.to_owned()),
            ..config(TelephonyProviderKind::Sinch, base)
        },
        true,
        Answer::json(200, &json!({ "callId": "sn-call-1" })),
    )
    .await?;
    assert_eq!(request.path, "/calling/v1/callouts");
    assert!(request
        .header("authorization")
        .starts_with("Application app-key-sinch:"));
    assert!(!request.header("x-timestamp").is_empty());
    assert_eq!(
        request.json()?,
        json!({
            "method": "ttsCallout",
            "ttsCallout": {
                "cli": "+15550000000",
                "destination": { "type": "number", "endpoint": "+15551112222" },
                "locale": "en-US",
                "text": "Disk full on db-1",
                "enableAce": false,
                "enableDice": true,
                "enablePie": false
            }
        })
    );
    assert_eq!(id.as_deref(), Some("sn-call-1"));
    Ok(())
}

#[tokio::test]
async fn sinch_text_without_a_plan_names_the_default_one() -> TestResult {
    let (request, _) = dispatch_to(TelephonyProviderKind::Sinch, false, json!({})).await?;
    assert_eq!(request.path, "/xms/v1/plan/batches");
    Ok(())
}

#[tokio::test]
async fn sip_voice_gateway_signs_hmac_payload_and_names_call_id() -> TestResult {
    let (request, id) = dispatch_to(
        TelephonyProviderKind::SipVoiceGateway,
        true,
        json!({ "callId": " sip-1 " }),
    )
    .await?;
    assert_eq!(request.path, "/call");
    assert_eq!(request.header("authorization"), "");
    let raw_body = String::from_utf8(request.body.to_vec())?;
    assert!(verify_sip_voice_gateway_signature(
        &raw_body,
        request.header("x-oneuptime-signature"),
        "key-1"
    ));
    let body = request.json()?;
    assert_eq!(body["to"], "+15551112222");
    assert_eq!(body["from"], "+15550000000");
    assert_eq!(body["message"], "Disk full on db-1");
    assert!(body["callId"].is_string());
    assert_eq!(id.as_deref(), Some("sip-1"));
    Ok(())
}

// ---------------------------------------------------------------- answers and failures

#[tokio::test]
async fn an_empty_or_unnamed_id_is_no_id() -> TestResult {
    for answer in [
        json!({ "id": "   " }),
        json!({ "id": 42 }),
        json!({ "data": {} }),
        json!([]),
    ] {
        let (_, id) = dispatch_to(TelephonyProviderKind::Telnyx, false, answer.clone()).await?;
        assert_eq!(id, None, "{answer}");
    }
    let (_, id) = dispatch_to(
        TelephonyProviderKind::Telnyx,
        false,
        json!({ "id": 42, "data": { "id": "tx-2" } }),
    )
    .await?;
    assert_eq!(id.as_deref(), Some("tx-2"), "a later field names it");
    Ok(())
}

#[tokio::test]
async fn a_provider_s_refusal_is_a_provider_error_with_its_status() -> TestResult {
    let server = FakeServer::start(vec![Answer::new(401, "invalid credentials")]).await?;
    let error = loopback_dispatcher()
        .dispatch(
            &config(TelephonyProviderKind::Sinch, &server.base),
            "+1555",
            "hi",
            false,
        )
        .await
        .err()
        .ok_or("refused")?;
    assert!(matches!(
        &error,
        TelephonyError::Provider { provider, status_code: 401, message }
            if provider == "Sinch" && message == "Sinch SMS returned HTTP 401."
    ));
    Ok(())
}

#[tokio::test]
async fn unreachable_provider_is_a_transport_error() -> TestResult {
    let error = loopback_dispatcher()
        .dispatch(
            &config(TelephonyProviderKind::Telnyx, &refused_url().await?),
            "+1555",
            "hi",
            false,
        )
        .await
        .err()
        .ok_or("unreachable")?;
    assert!(matches!(
        &error,
        TelephonyError::Transport(message)
            if message == "Telnyx: request failed (it could not be connected to)."
    ));
    Ok(())
}

#[tokio::test]
async fn a_request_that_cannot_be_built_is_a_configuration_error() -> TestResult {
    let dispatcher = AlternativeTelephonyDispatcher::new();
    let bad_url = AlternativeProviderConfig {
        base_url: "not a url".to_owned(),
        ..config(TelephonyProviderKind::Telnyx, "")
    };
    let bad_key = AlternativeProviderConfig {
        api_key: "key\nwith a line break".to_owned(),
        ..config(
            TelephonyProviderKind::SipVoiceGateway,
            "https://sip.example",
        )
    };
    for cfg in [bad_url, bad_key] {
        let error = dispatcher
            .dispatch(&cfg, "+1555", "hi", false)
            .await
            .err()
            .ok_or("unbuildable")?;
        assert!(
            matches!(error, TelephonyError::Validation(_)),
            "{:?}",
            cfg.kind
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
                &config(TelephonyProviderKind::SipVoiceGateway, &server.base),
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
    assert!(request.form_field("Twiml").ends_with(
        r#"<Say voice="Polly.Joanna" language="en-US">Disk full</Say><Hangup/></Response>"#
    ));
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
async fn unreachable_dispatch_is_a_bad_gateway() -> TestResult {
    let error = dispatcher()
        .dispatch(&gateway_config(&refused_url().await?), "+1555", "hi", false)
        .await
        .err()
        .ok_or("unreachable")?;
    assert!(matches!(
        &error,
        TelephonyError::Provider { status_code: 502, message, .. }
            if message.contains("could not be reached")
    ));
    Ok(())
}

/// Whichever provider a server is said to be, the server itself, its private networks and its
/// cloud's metadata are not reached unless the installation allows it.
#[tokio::test]
async fn no_provider_s_server_is_reached_in_the_installations_own_network() -> TestResult {
    let server =
        FakeServer::start(vec![Answer::json(200, &json!({ "id": "should-not-hit" }))]).await?;
    let dispatcher = AlternativeTelephonyDispatcher::new();
    let sentence = |kind: TelephonyProviderKind, why: &str| {
        match kind {
        TelephonyProviderKind::Gateway => "Not delivered: the URL of the SMS and call gateway is not allowed. Your administrator can see why in the server's log.".to_owned(),
        TelephonyProviderKind::SipVoiceGateway => format!("SIP Voice Gateway: request failed (Webhook URL {why})."),
        TelephonyProviderKind::HttpTemplate => format!("HTTP Template: request failed (Webhook URL {why})."),
        kind => format!("{kind:?}: request failed (Webhook URL {why})."),
    }
    };
    let private = "points to a private network address and is not allowed. Self-hosted instances can allow this by setting ALLOW_PRIVATE_NETWORK_WEBHOOKS or PRIVATE_NETWORK_WEBHOOK_ALLOWLIST.";
    let forbidden = "points to a private, loopback, or link-local address and is not allowed.";

    for kind in [
        TelephonyProviderKind::HttpTemplate,
        TelephonyProviderKind::Telnyx,
        TelephonyProviderKind::Twilio,
        TelephonyProviderKind::Gateway,
        TelephonyProviderKind::SipVoiceGateway,
    ] {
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
            ("file:///etc/passwd", "must use http or https protocol."),
        ] {
            let cfg = AlternativeProviderConfig {
                base_url: url.to_owned(),
                ..config(kind, url)
            };
            for is_call in [false, true] {
                let refused = dispatcher
                    .dispatch(&cfg, "+15551112222", "hi", is_call)
                    .await;
                assert!(
                    matches!(&refused, Err(TelephonyError::Validation(m)) if *m == sentence(kind, why)),
                    "{kind:?} at {url}: {refused:?}"
                );
            }
        }
    }
    assert_eq!(server.hits(), 0, "nothing was sent");
    Ok(())
}

#[tokio::test]
async fn a4_t3_16_all_six_alternative_voice_providers_emit_dtmf_gather_payloads() -> TestResult {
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
        acs_rec["recognizeOptions"]["dtmfOptions"]["interToneTimeoutInSeconds"],
        10
    );

    // 4. Sinch ACE SVAML runMenu DTMF payload
    let sinch_svaml = build_sinch_ace_dtmf_svaml("High priority incident.", Some("en-US"), &gather);
    assert_eq!(sinch_svaml["action"]["name"], "runMenu");
    assert_eq!(sinch_svaml["action"]["menus"][0]["maxDigits"], 1);
    assert_eq!(sinch_svaml["action"]["menus"][0]["timeoutMills"], 10_000);

    // 5 & 6. Live dispatcher wire tests for Telnyx, Vonage, Sinch, Azure ACS, SIP Voice Gateway
    let answer_json = json!({
        "call_control_id": "c1",
        "uuid": "u1",
        "callId": "s1",
        "callConnectionId": "a1"
    });
    let server = FakeServer::start(vec![Answer::json(200, &answer_json)]).await?;
    let dispatcher = loopback_dispatcher();

    // Telnyx call carries <Gather>
    let mut telnyx_cfg = config(TelephonyProviderKind::Telnyx, &server.base);
    telnyx_cfg.region_or_plan = Some("texml-app-1".to_owned());
    telnyx_cfg.dtmf_gather = Some(gather.clone());
    dispatcher
        .dispatch(&telnyx_cfg, "+15551234567", "Alert", true)
        .await?;
    let reqs = server.requests();
    let captured = reqs.last().ok_or("telnyx capture")?;
    let body: Value = serde_json::from_slice(&captured.body)?;
    assert!(body["Texml"]
        .as_str()
        .unwrap_or("")
        .contains("<Gather input=\"dtmf\""));

    // Vonage call carries NCCO `input` action
    let mut vonage_cfg = config(TelephonyProviderKind::Vonage, &server.base);
    vonage_cfg.api_secret = Some(test_rsa_private_key_pem()?);
    vonage_cfg.dtmf_gather = Some(gather.clone());
    dispatcher
        .dispatch(&vonage_cfg, "+15551234567", "Alert", true)
        .await?;
    let reqs = server.requests();
    let captured = reqs.last().ok_or("vonage capture")?;
    let body: Value = serde_json::from_slice(&captured.body)?;
    let ncco = body["ncco"].as_array().ok_or("ncco array")?;
    assert!(ncco
        .iter()
        .any(|a| a["action"] == "input" && a["dtmf"]["maxDigits"] == 1));

    // Sinch call switches to `customCallout` with `runMenu`
    let mut sinch_cfg = config(TelephonyProviderKind::Sinch, &server.base);
    sinch_cfg.api_secret = Some(STANDARD.encode(b"sinch-secret-bytes"));
    sinch_cfg.dtmf_gather = Some(gather.clone());
    dispatcher
        .dispatch(&sinch_cfg, "+15551234567", "Alert", true)
        .await?;
    let reqs = server.requests();
    let captured = reqs.last().ok_or("sinch capture")?;
    let body: Value = serde_json::from_slice(&captured.body)?;
    assert_eq!(body["method"], "customCallout");
    assert!(body["customCallout"]["ace"]
        .as_str()
        .unwrap_or("")
        .contains("runMenu"));

    // Azure ACS call includes `operationContext` with dtmf gather
    let mut acs_cfg = config(TelephonyProviderKind::AzureAcs, &server.base);
    acs_cfg.api_key = STANDARD.encode(b"azure-acs-access-key-bytes");
    acs_cfg.status_callback_url = Some("https://app.example.test/cb".to_owned());
    acs_cfg.dtmf_gather = Some(gather.clone());
    dispatcher
        .dispatch(&acs_cfg, "+15551234567", "Alert", true)
        .await?;
    let reqs = server.requests();
    let captured = reqs.last().ok_or("acs capture")?;
    let body: Value = serde_json::from_slice(&captured.body)?;
    assert!(body["operationContext"]
        .as_str()
        .unwrap_or("")
        .contains("\"numDigits\":1"));

    // SIP Voice Gateway call includes structured `dtmf` field
    let mut sip_cfg = config(TelephonyProviderKind::SipVoiceGateway, &server.base);
    sip_cfg.dtmf_gather = Some(gather);
    dispatcher
        .dispatch(&sip_cfg, "+15551234567", "Alert", true)
        .await?;
    let reqs = server.requests();
    let captured = reqs.last().ok_or("sip capture")?;
    let body: Value = serde_json::from_slice(&captured.body)?;
    assert_eq!(body["dtmf"]["numDigits"], 1);
    assert_eq!(body["dtmf"]["timeoutSeconds"], 10);

    Ok(())
}
