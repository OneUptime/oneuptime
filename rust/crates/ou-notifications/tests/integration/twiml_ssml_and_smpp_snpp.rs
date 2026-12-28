//! Twilio Voice SSML (`<say-as>`, `<break>`, `is_ssml_voice`, spaced-letter
//! fallback, `CALL_VOICES` / `CALL_LANGUAGE_VOICES`) and live loopback TCP
//! SMPP v3.4 + RFC 1861 SNPP tests (#13851).

use axum::body::Bytes;
use axum::http::StatusCode;
use axum::routing::post;
use axum::Router;
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::smpp_encoding::segment_sms_message;
use ou_notifications::smpp_snpp::{
    decode_smpp_pdu, encode_snpp_data_block, infer_address_ton_npi, parse_snpp_response_line,
    SmppCommandId, SmppSettings, SnppSettings, SMPP_HEADER_LENGTH, SMPP_STATUS_ROK,
};
use ou_notifications::{
    build_plivo_voice_xml, build_polly_ssml, build_speech_attempts, build_telnyx_texml,
    build_twiml_for_call_with_speech, get_call_voice, get_call_voice_for_language, is_ssml_voice,
    is_twilio_twiml_or_voice_error, project_call_sms_config_to_alternative_config,
    resolve_polly_voice_id, AlternativeProviderConfig, AlternativeTelephonyDispatcher,
    CallSpeechOptions, TelephonyError, TelephonyProviderKind, TwilioClient, TwimlStep,
    CALL_LANGUAGE_VOICES, CALL_VOICES,
};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

use crate::telephony_support::{loopback_dispatcher, project_config};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A project's account with `provider`, read as a message goes out through it.
fn account_with(
    provider: &str,
    settings: Value,
    secrets: &Value,
) -> Result<AlternativeProviderConfig, String> {
    project_call_sms_config_to_alternative_config(&project_config(provider, settings, secrets))
        .ok_or_else(|| format!("no {provider} account"))
}

#[test]
fn ssml_voice_spells_record_numbers_and_codes_with_say_as_and_break() {
    assert_eq!(CALL_VOICES.len(), 6);
    assert_eq!(CALL_LANGUAGE_VOICES.len(), 32);
    assert!(is_ssml_voice(Some("Polly.Joanna-Neural")));
    assert!(is_ssml_voice(Some("Google.en-US-Neural2-F")));
    assert!(is_ssml_voice(Some("Polly.Vicki-Neural")));
    assert!(!is_ssml_voice(None));
    assert!(!is_ssml_voice(Some("Polly.Joanna"))); // legacy Standard voice not in catalog
    assert!(!is_ssml_voice(Some("alice")));

    let steps = [
        TwimlStep::SaySpoken {
            message: "OneUptime alert: INC-42 and P1-7 and #99. Verification code: 482913."
                .to_owned(),
            record_number: Some("INC-42".to_owned()),
            code: Some("482913".to_owned()),
        },
        TwimlStep::Hangup,
    ];

    let ssml_opts = CallSpeechOptions {
        voice: Some("Polly.Joanna-Neural".to_owned()),
        record_number_prefixes: vec!["P1-".to_owned(), "#".to_owned()],
        is_ssml_allowed: true,
        say_number_template: None,
    };
    let xml = build_twiml_for_call_with_speech(&steps, &ssml_opts);
    assert!(xml.contains(r#"<Say voice="Polly.Joanna-Neural" language="en-US">"#));
    assert!(xml.contains("One Uptime alert: "));
    assert!(xml.contains(r#"<say-as interpret-as="characters">INC</say-as> 42"#));
    assert!(xml.contains(r#"<say-as interpret-as="characters">P1</say-as>, 7"#));
    assert!(xml.contains("number 99"));
    assert!(xml.contains(
        r#"<say-as interpret-as="characters">4</say-as><break time="500ms"/><say-as interpret-as="characters">8</say-as><break time="500ms"/><say-as interpret-as="characters">2</say-as><break time="500ms"/><say-as interpret-as="characters">9</say-as><break time="500ms"/><say-as interpret-as="characters">1</say-as><break time="500ms"/><say-as interpret-as="characters">3</say-as>"#
    ));

    // When SSML is disabled OR voice is None (account default), emit spaced-letter fallback & bare <Say>.
    let fallback_opts = CallSpeechOptions {
        voice: None,
        record_number_prefixes: vec!["P1-".to_owned(), "#".to_owned()],
        is_ssml_allowed: true,
        say_number_template: None,
    };
    let plain = build_twiml_for_call_with_speech(&steps, &fallback_opts);
    assert!(plain.contains("<Say>One Uptime alert: I N C 42 and P 1, 7 and number 99. Verification code: 4  8  2  9  1  3.</Say>"));
    assert!(!plain.contains("<say-as"));
    assert!(!plain.contains("<break"));
}

#[test]
fn language_voice_matching_preserves_gender_and_provider_and_handles_persian_none() {
    let joanna = get_call_voice(Some("Polly.Joanna-Neural"));
    let matthew = get_call_voice(Some("Polly.Matthew-Neural"));
    assert_eq!(
        get_call_voice_for_language(joanna, Some("de")).map(|v| v.value),
        Some("Polly.Vicki-Neural")
    );
    assert_eq!(
        get_call_voice_for_language(matthew, Some("de")).map(|v| v.value),
        Some("Polly.Daniel-Neural")
    );
    assert_eq!(
        get_call_voice_for_language(joanna, Some("ja")).map(|v| v.value),
        Some("Polly.Kazuha-Neural")
    );
    assert_eq!(
        get_call_voice_for_language(joanna, Some("fa")),
        None,
        "Persian has no neural TTS voice"
    );
    assert_eq!(get_call_voice_for_language(None, Some("de")), None);
}

#[test]
fn provider_xml_and_ssml_helpers_match_node() {
    assert_eq!(
        build_plivo_voice_xml("Alert <1>", Some("Polly.Joanna"), Some("en-US")),
        r#"<?xml version="1.0" encoding="UTF-8"?><Response><Speak voice="Polly.Joanna" language="en-US">Alert &lt;1&gt;</Speak><Hangup/></Response>"#
    );
    assert_eq!(
        build_telnyx_texml("Alert & test", None, None),
        r#"<?xml version="1.0" encoding="UTF-8"?><Response><Say>Alert &amp; test</Say><Hangup/></Response>"#
    );
    assert_eq!(
        build_polly_ssml("Line 1\nLine 2"),
        r#"<speak>Line 1<break time="400ms"/>Line 2</speak>"#
    );
    assert_eq!(resolve_polly_voice_id(None, Some("de-DE")), "VICKI");
    assert_eq!(
        resolve_polly_voice_id(Some("joanna"), Some("de-DE")),
        "JOANNA"
    );
}

fn make_smpp_resp(command_id: u32, status: u32, seq: u32, body: &[u8]) -> Vec<u8> {
    let len = (SMPP_HEADER_LENGTH + body.len()) as u32;
    let mut out = Vec::with_capacity(len as usize);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&command_id.to_be_bytes());
    out.extend_from_slice(&status.to_be_bytes());
    out.extend_from_slice(&seq.to_be_bytes());
    out.extend_from_slice(body);
    out
}

#[tokio::test]
async fn smpp_v34_live_tcp_bind_submit_unbind_exchange() -> TestResult {
    assert_eq!(segment_sms_message("hello", 0).data_coding, 0x00);
    let ucs2 = segment_sms_message("Alert 🚨", 0);
    assert_eq!(ucs2.data_coding, 0x08);
    assert!(ucs2.segments[0].len() > "Alert ".len() * 2);

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;

    let server_task = tokio::spawn(async move {
        let Ok((mut stream, _)) = listener.accept().await else {
            return;
        };
        for _ in 0..3 {
            let mut hdr = [0u8; SMPP_HEADER_LENGTH];
            if stream.read_exact(&mut hdr).await.is_err() {
                break;
            }
            let len = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
            let mut full = hdr.to_vec();
            if len > SMPP_HEADER_LENGTH {
                let mut body = vec![0u8; len - SMPP_HEADER_LENGTH];
                if stream.read_exact(&mut body).await.is_err() {
                    break;
                }
                full.extend_from_slice(&body);
            }
            let Ok(pdu) = decode_smpp_pdu(&full) else {
                break;
            };
            let resp = if pdu.command_id == SmppCommandId::BindTransceiver as u32 {
                make_smpp_resp(
                    SmppCommandId::BindTransceiverResp as u32,
                    SMPP_STATUS_ROK,
                    pdu.sequence_number,
                    b"mock-smsc\0",
                )
            } else if pdu.command_id == SmppCommandId::SubmitSm as u32 {
                make_smpp_resp(
                    SmppCommandId::SubmitSmResp as u32,
                    SMPP_STATUS_ROK,
                    pdu.sequence_number,
                    b"smpp-msg-42\0",
                )
            } else {
                make_smpp_resp(
                    SmppCommandId::UnbindResp as u32,
                    SMPP_STATUS_ROK,
                    pdu.sequence_number,
                    &[],
                )
            };
            let _ = stream.write_all(&resp).await;
        }
    });

    let dispatcher = AlternativeTelephonyDispatcher::new().with_ssrf_policy(SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    });
    let cfg = AlternativeProviderConfig {
        kind: TelephonyProviderKind::Smpp,
        base_url: format!("smpp://127.0.0.1:{}", addr.port()),
        api_key: "esme-user".to_owned(),
        api_secret: Some("esme-pass".to_owned()),
        from: "+15550001111".to_owned(),
        ..AlternativeProviderConfig::default()
    };

    let res = dispatcher
        .dispatch(&cfg, "+15552223333", "Core DB alert", false)
        .await?;
    assert_eq!(res.provider, TelephonyProviderKind::Smpp);
    assert_eq!(res.external_id.as_deref(), Some("smpp-msg-42"));
    assert_eq!(res.status_code, 200);
    // The session stays bound for the account's next message, and for its receipts, until
    // it is let go: then it unbinds.
    assert_eq!(ou_notifications::smpp_session::active_session_count(), 1);
    ou_notifications::smpp_session::close_all().await;
    tokio::time::timeout(Duration::from_secs(5), server_task).await??;
    Ok(())
}

/// A `submit_sm` as an SMSC reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SubmittedSm {
    source: (u8, u8, String),
    dest: (u8, u8, String),
    esm_class: u8,
    registered_delivery: u8,
    data_coding: u8,
    short_message: Vec<u8>,
}

fn c_string(body: &[u8], at: &mut usize) -> String {
    let rest = body.get(*at..).unwrap_or_default();
    let end = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
    let text = String::from_utf8_lossy(&rest[..end]).into_owned();
    *at += end + 1;
    text
}

fn octet(body: &[u8], at: &mut usize) -> u8 {
    let value = body.get(*at).copied().unwrap_or(0);
    *at += 1;
    value
}

fn read_submit_sm(body: &[u8]) -> SubmittedSm {
    let mut at = 0;
    let _service_type = c_string(body, &mut at);
    let (source_ton, source_npi) = (octet(body, &mut at), octet(body, &mut at));
    let source = (source_ton, source_npi, c_string(body, &mut at));
    let (dest_ton, dest_npi) = (octet(body, &mut at), octet(body, &mut at));
    let dest = (dest_ton, dest_npi, c_string(body, &mut at));
    let esm_class = octet(body, &mut at);
    let _protocol_id = octet(body, &mut at);
    let _priority = octet(body, &mut at);
    let _schedule = c_string(body, &mut at);
    let _validity = c_string(body, &mut at);
    let registered_delivery = octet(body, &mut at);
    let _replace = octet(body, &mut at);
    let data_coding = octet(body, &mut at);
    let _default_msg_id = octet(body, &mut at);
    let length = usize::from(octet(body, &mut at));
    let short_message = body.get(at..at + length).unwrap_or_default().to_vec();
    SubmittedSm {
        source,
        dest,
        esm_class,
        registered_delivery,
        data_coding,
        short_message,
    }
}

/// An SMSC that binds, takes each `submit_sm` as `MSG-<n>`, and keeps the bind's body and
/// every `submit_sm` it was sent.
async fn recording_smsc(
) -> Result<(u16, Arc<std::sync::Mutex<(Vec<u8>, Vec<SubmittedSm>)>>), std::io::Error> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let seen: Arc<std::sync::Mutex<(Vec<u8>, Vec<SubmittedSm>)>> = Arc::default();
    let kept = Arc::clone(&seen);
    tokio::spawn(async move {
        let Ok((mut stream, _)) = listener.accept().await else {
            return;
        };
        let mut taken = 0u32;
        loop {
            let mut hdr = [0u8; SMPP_HEADER_LENGTH];
            if stream.read_exact(&mut hdr).await.is_err() {
                break;
            }
            let len = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
            let mut full = hdr.to_vec();
            if len > SMPP_HEADER_LENGTH {
                let mut body = vec![0u8; len - SMPP_HEADER_LENGTH];
                if stream.read_exact(&mut body).await.is_err() {
                    break;
                }
                full.extend_from_slice(&body);
            }
            let Ok(pdu) = decode_smpp_pdu(&full) else {
                break;
            };
            let resp = if pdu.command_id == SmppCommandId::BindTransceiver as u32 {
                if let Ok(mut seen) = kept.lock() {
                    seen.0 = pdu.body.clone();
                }
                make_smpp_resp(
                    SmppCommandId::BindTransceiverResp as u32,
                    SMPP_STATUS_ROK,
                    pdu.sequence_number,
                    b"mock-smsc\0",
                )
            } else if pdu.command_id == SmppCommandId::SubmitSm as u32 {
                if let Ok(mut seen) = kept.lock() {
                    seen.1.push(read_submit_sm(&pdu.body));
                }
                taken += 1;
                make_smpp_resp(
                    SmppCommandId::SubmitSmResp as u32,
                    SMPP_STATUS_ROK,
                    pdu.sequence_number,
                    format!("MSG-{taken}\0").as_bytes(),
                )
            } else {
                make_smpp_resp(
                    pdu.command_id | 0x8000_0000,
                    SMPP_STATUS_ROK,
                    pdu.sequence_number,
                    &[],
                )
            };
            let _ = stream.write_all(&resp).await;
            if pdu.command_id == SmppCommandId::Unbind as u32 {
                break;
            }
        }
    });
    Ok((port, seen))
}

/// A text longer than one SMS goes out over SMPP in concatenated parts, as Node's
/// `SmppSmsProvider` sent it: GSM-7 septets, each part led by its User Data Header
/// (`esm_class` 0x40), the delivery receipt asked for on the first part only, and the first
/// part's message id the message's; the account's system type in the bind, and its own TON and
/// NPI on the sender and the recipient.
#[tokio::test]
async fn a_long_text_goes_out_over_smpp_in_parts_with_the_account_s_settings() -> TestResult {
    let (port, seen) = recording_smsc().await?;
    let dispatcher = AlternativeTelephonyDispatcher::new().with_ssrf_policy(SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    });
    let cfg = AlternativeProviderConfig {
        kind: TelephonyProviderKind::Smpp,
        base_url: format!("smpp://127.0.0.1:{port}"),
        api_key: "esme-parts".to_owned(),
        api_secret: Some("esme-pass".to_owned()),
        from: "OneUptime Alerts".to_owned(),
        smpp: SmppSettings {
            system_type: "OU".to_owned(),
            dest_addr_ton: Some(2),
            dest_addr_npi: Some(9),
            ..SmppSettings::default()
        },
        ..AlternativeProviderConfig::default()
    };
    // 200 characters, one of them an extension character: two parts.
    let text = format!("Checkout API is down @ {}{}", "x".repeat(170), "[eu]");
    let res = dispatcher
        .dispatch(&cfg, "+15552223333", &text, false)
        .await?;
    assert_eq!(res.external_id.as_deref(), Some("MSG-1"));
    ou_notifications::smpp_session::close_all().await;

    let (bind, submitted) = seen.lock().map_err(|_| "poisoned")?.clone();
    // system_id, password, system_type.
    assert!(bind.starts_with(b"esme-parts\0esme-pass\0OU\0"), "{bind:?}");
    assert_eq!(submitted.len(), 2, "{submitted:?}");
    let septets = ou_notifications::smpp_encoding::encode_gsm7(&text);
    for (index, part) in submitted.iter().enumerate() {
        // The alphanumeric sender cut to 11 characters (TON 5, NPI 0); the recipient's digits
        // with the account's own TON and NPI.
        assert_eq!(part.source, (5, 0, "OneUptime A".to_owned()));
        assert_eq!(part.dest, (2, 9, "15552223333".to_owned()));
        assert_eq!(part.esm_class, 0x40);
        assert_eq!(part.data_coding, 0x00);
        assert_eq!(part.registered_delivery, u8::from(index == 0));
        assert_eq!(part.short_message[..3], [0x05, 0x00, 0x03]);
        assert_eq!(
            part.short_message[4..6],
            [2, u8::try_from(index + 1).unwrap_or(0)]
        );
    }
    // Both parts share one reference, and together they are the text, `@` written as GSM-7's
    // 0x00 and `[` and `]` as their escapes.
    assert_eq!(submitted[0].short_message[3], submitted[1].short_message[3]);
    let joined: Vec<u8> = submitted
        .iter()
        .flat_map(|part| part.short_message[6..].to_vec())
        .collect();
    assert_eq!(joined, septets);
    assert!(joined.contains(&0x00));
    Ok(())
}

/// Each address's type of number and numbering plan, as Node's `inferAddressTonNpi` gave them:
/// a number written with `+` is international, six digits or fewer without it a short code,
/// more an international number too; anything else an alphanumeric sender ID cut to 11
/// characters; the account's own TON and NPI win.
#[test]
fn smpp_addresses_get_node_s_type_of_number_and_numbering_plan() {
    let inferred = |raw: &str| infer_address_ton_npi(raw, None, None);
    assert_eq!(inferred("+15552223333"), ("15552223333".to_owned(), 1, 1));
    assert_eq!(inferred(" 15552223333 "), ("15552223333".to_owned(), 1, 1));
    assert_eq!(inferred("123456"), ("123456".to_owned(), 0, 1));
    assert_eq!(inferred("+123456"), ("123456".to_owned(), 1, 1));
    assert_eq!(inferred("1234567"), ("1234567".to_owned(), 1, 1));
    assert_eq!(
        inferred("OneUptime Alerts"),
        ("OneUptime A".to_owned(), 5, 0)
    );
    assert_eq!(inferred("+"), ("+".to_owned(), 5, 0));
    assert_eq!(inferred(""), (String::new(), 0, 0));
    assert_eq!(
        infer_address_ton_npi("+15552223333", Some(2), Some(9)),
        ("15552223333".to_owned(), 2, 9)
    );
    assert_eq!(
        infer_address_ton_npi("", Some(1), None),
        (String::new(), 1, 0)
    );
}

/// An SMPP account's settings are read as Node's `SmppSmsProvider` read them: the sender as
/// `sourceAddr` before `fromNumber`, the system type, the bind mode, the account's timings and
/// its own TON and NPI, the CA among the secrets first, the password as written, and switches
/// and numbers written as text too; a port or bind mode Node refused is refused in its words,
/// before anything is sent.
#[tokio::test]
async fn an_smpp_account_s_settings_are_read_as_node_read_them() -> TestResult {
    let cfg = account_with(
        "SMPP",
        json!({
            "host": "smsc.internal",
            "port": "2776",
            "useTls": "true",
            "systemId": "esme",
            "systemType": "OU",
            "sourceAddr": "OneUptime",
            "fromNumber": "+15550000000",
            "bindMode": "transmitter",
            "enquireLinkIntervalMs": 5000,
            "responseTimeoutMs": "7000",
            "sourceAddrTon": 5,
            "sourceAddrNpi": "0",
            "destAddrTon": 257,
            "destAddrNpi": 1,
            "rejectUnauthorized": "false",
            "customCaPem": "config-ca"
        }),
        &json!({ "password": "secret", "customCaPem": "secrets-ca" }),
    )?;
    assert_eq!(cfg.kind, TelephonyProviderKind::Smpp);
    assert_eq!(cfg.base_url, "smpp://smsc.internal:2776");
    assert!(cfg.use_tls);
    assert_eq!(cfg.api_key, "esme");
    assert_eq!(cfg.api_secret.as_deref(), Some("secret"));
    assert_eq!(cfg.from, "OneUptime");
    assert_eq!(cfg.custom_ca_pem.as_deref(), Some("secrets-ca"));
    assert_eq!(cfg.reject_unauthorized, Some(false));
    assert_eq!(
        cfg.smpp,
        SmppSettings {
            system_type: "OU".to_owned(),
            bind_mode: Some("transmitter".to_owned()),
            enquire_link_interval_ms: Some(5000),
            response_timeout_ms: Some(7000),
            source_addr_ton: Some(5),
            source_addr_npi: Some(0),
            // 257 & 0xff, as Node's encoder wrote it.
            dest_addr_ton: Some(1),
            dest_addr_npi: Some(1),
        }
    );
    // The dashboard's sender, and nothing else set: the defaults.
    let plain = account_with(
        "SMPP",
        json!({ "host": "smsc.internal", "systemId": "esme", "fromNumber": "+15550000000" }),
        &json!({ "password": "secret" }),
    )?;
    assert_eq!(plain.base_url, "smpp://smsc.internal:2775");
    assert_eq!(plain.from, "+15550000000");
    assert_eq!(plain.smpp, SmppSettings::default());

    let account = |config: Value, password: &str| {
        account_with("SMPP", config, &json!({ "password": password }))
    };
    // The password is sent as it was written, its spaces too (`readRawString`).
    let spaced = account(
        json!({ "host": "smsc.internal", "systemId": "esme" }),
        " pass word ",
    )?;
    assert_eq!(spaced.api_secret.as_deref(), Some(" pass word "));
    // `isValidPort` and `VALID_SMPP_BIND_MODES`, in Node's words.
    let dispatcher = AlternativeTelephonyDispatcher::new();
    for (config, refusal) in [
        (
            json!({ "host": "smsc.internal", "systemId": "esme", "port": 70000 }),
            "SMPP: Port must be an integer between 1 and 65535.",
        ),
        (
            json!({ "host": "smsc.internal", "systemId": "esme", "port": "2775.5" }),
            "SMPP: Port must be an integer between 1 and 65535.",
        ),
        (
            json!({ "host": "smsc.internal", "systemId": "esme", "bindMode": "receiver" }),
            "SMPP: Bind Mode must be \"transceiver\" or \"transmitter\".",
        ),
    ] {
        let refused = account(config, "secret")?;
        let said = dispatcher
            .dispatch(&refused, "+15552223333", "Checkout API is down", false)
            .await
            .err()
            .map(|err| err.to_string())
            .unwrap_or_default();
        assert!(said.contains(refusal), "{said}");
    }
    Ok(())
}

#[tokio::test]
async fn snpp_rfc1861_live_tcp_dialogue_and_dot_stuffing() -> TestResult {
    assert_eq!(
        encode_snpp_data_block("line1\n.dotline\nline3"),
        "line1\r\n..dotline\r\nline3\r\n.\r\n"
    );
    assert_eq!(parse_snpp_response_line("250 Message Sent\r\n")?.code, 250);
    assert!(parse_snpp_response_line("NOT_SNPP").is_err());

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;

    let server_task = tokio::spawn(async move {
        let Ok((stream, _)) = listener.accept().await else {
            return;
        };
        let mut reader = BufReader::new(stream);
        let _ = reader
            .get_mut()
            .write_all(b"220 SNPP Gateway Ready\r\n")
            .await;
        loop {
            let mut line = String::new();
            let Ok(n) = reader.read_line(&mut line).await else {
                break;
            };
            if n == 0 {
                break;
            }
            let upper = line.trim().to_ascii_uppercase();
            if upper.starts_with("LOGI ")
                || upper.starts_with("PAGE ")
                || upper.starts_with("MESS ")
            {
                let _ = reader.get_mut().write_all(b"250 OK\r\n").await;
            } else if upper == "SEND" {
                let _ = reader
                    .get_mut()
                    .write_all(b"250 Message Sent Successfully\r\n")
                    .await;
            } else if upper == "QUIT" {
                let _ = reader.get_mut().write_all(b"221 Goodbye\r\n").await;
                break;
            }
        }
    });

    let dispatcher = AlternativeTelephonyDispatcher::new().with_ssrf_policy(SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    });
    let cfg = AlternativeProviderConfig {
        kind: TelephonyProviderKind::Snpp,
        base_url: format!("snpp://127.0.0.1:{}", addr.port()),
        api_key: "ops-login".to_owned(),
        api_secret: Some("ops-pass".to_owned()),
        ..AlternativeProviderConfig::default()
    };

    let res = dispatcher
        .dispatch(&cfg, "5551234", "Reactor coolant pump warning", false)
        .await?;
    assert_eq!(res.provider, TelephonyProviderKind::Snpp);
    assert_eq!(res.status_code, 250);
    assert_eq!(
        res.external_id.as_deref(),
        Some("Message Sent Successfully")
    );
    let _ = server_task.await;
    Ok(())
}

/// A fake SNPP gateway on 127.0.0.1 - over TLS with `tls` - that greets after `delay`, takes
/// `DATA` when `data_code` is 354 (a level-1 server answers 500), answers every other command
/// as taken, and keeps each line it was sent.
async fn fake_snpp(
    tls: Option<Arc<rustls::ServerConfig>>,
    data_code: u16,
    delay: Duration,
) -> Result<(u16, Arc<Mutex<Vec<String>>>), std::io::Error> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let lines: Arc<Mutex<Vec<String>>> = Arc::default();
    let kept = Arc::clone(&lines);
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let kept = Arc::clone(&kept);
            let tls = tls.clone();
            tokio::spawn(async move {
                match tls {
                    Some(config) => {
                        if let Ok(stream) =
                            tokio_rustls::TlsAcceptor::from(config).accept(tcp).await
                        {
                            serve_snpp(stream, kept, data_code, delay).await;
                        }
                    }
                    None => serve_snpp(tcp, kept, data_code, delay).await,
                }
            });
        }
    });
    Ok((port, lines))
}

async fn serve_snpp<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    lines: Arc<Mutex<Vec<String>>>,
    data_code: u16,
    delay: Duration,
) {
    tokio::time::sleep(delay).await;
    let mut reader = BufReader::new(stream);
    if reader
        .get_mut()
        .write_all(b"220 SNPP Gateway Ready\r\n")
        .await
        .is_err()
    {
        return;
    }
    let mut in_data = false;
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let line = line.trim_end_matches(['\r', '\n']).to_string();
        if let Ok(mut kept) = lines.lock() {
            kept.push(line.clone());
        }
        let answer: &[u8] = if in_data {
            if line != "." {
                continue;
            }
            in_data = false;
            b"250 Message OK\r\n"
        } else {
            match line.to_ascii_uppercase().as_str() {
                "DATA" if data_code == 354 => {
                    in_data = true;
                    b"354 Begin Input; End with <CRLF>'.'<CRLF>\r\n"
                }
                "DATA" => b"500 Command Not Implemented\r\n",
                "SEND" => b"250 Message Sent Successfully\r\n",
                "QUIT" => {
                    let _ = reader.get_mut().write_all(b"221 OK, Goodbye\r\n").await;
                    break;
                }
                _ => b"250 OK\r\n",
            }
        };
        if reader.get_mut().write_all(answer).await.is_err() {
            break;
        }
    }
}

fn snpp_account(port: u16, settings: SnppSettings) -> AlternativeProviderConfig {
    AlternativeProviderConfig {
        kind: TelephonyProviderKind::Snpp,
        base_url: format!("snpp://127.0.0.1:{port}"),
        api_key: "ops-login".to_owned(),
        api_secret: Some("ops-pass".to_owned()),
        snpp: settings,
        ..AlternativeProviderConfig::default()
    }
}

fn lines_of(lines: &Arc<Mutex<Vec<String>>>) -> Vec<String> {
    lines.lock().map(|kept| kept.clone()).unwrap_or_default()
}

/// An SNPP account's settings, as Node's `SnppSmsProvider` honoured them (#15672): a page goes
/// out with `DATA` when the account says so, even on one line; a level-1 gateway without
/// `DATA` is sent a page of several lines with `MESS` on one, unless the account asks for
/// `DATA`; and the gateway's every answer is waited for the account's own timeout.
#[tokio::test]
async fn an_snpp_account_s_multi_line_and_timeout_settings_are_honoured() -> TestResult {
    let dispatcher = loopback_dispatcher();
    let multi_line = SnppSettings {
        use_multi_line_data: true,
        timeout_ms: None,
    };

    let (port, lines) = fake_snpp(None, 354, Duration::ZERO).await?;
    let sent = dispatcher
        .dispatch(
            &snpp_account(port, multi_line.clone()),
            "5551234",
            "Pump warning",
            false,
        )
        .await?;
    assert_eq!(sent.status_code, 250);
    assert_eq!(
        lines_of(&lines),
        [
            "LOGI ops-login ops-pass",
            "PAGE 5551234",
            "DATA",
            "Pump warning",
            ".",
            "SEND",
            "QUIT"
        ]
    );

    let (port, lines) = fake_snpp(None, 500, Duration::ZERO).await?;
    dispatcher
        .dispatch(
            &snpp_account(port, SnppSettings::default()),
            "5551234",
            "Line one\nLine two",
            false,
        )
        .await?;
    let seen = lines_of(&lines);
    assert_eq!(seen[2..4], ["DATA", "MESS Line one Line two"], "{seen:?}");
    let refused = dispatcher
        .dispatch(
            &snpp_account(port, multi_line),
            "5551234",
            "Line one",
            false,
        )
        .await
        .err()
        .map(|err| err.to_string())
        .unwrap_or_default();
    assert!(
        refused.contains("SNPP DATA rejected: 500 Command Not Implemented"),
        "{refused}"
    );

    let (port, _) = fake_snpp(None, 354, Duration::from_secs(3)).await?;
    let started = std::time::Instant::now();
    let slow = dispatcher
        .dispatch(
            &snpp_account(
                port,
                SnppSettings {
                    use_multi_line_data: false,
                    timeout_ms: Some(300),
                },
            ),
            "5551234",
            "Pump warning",
            false,
        )
        .await
        .err()
        .map(|err| err.to_string())
        .unwrap_or_default();
    assert!(
        slow.contains("SNPP: Timed out after 300ms waiting for server response."),
        "{slow}"
    );
    assert!(started.elapsed() < Duration::from_secs(2));
    Ok(())
}

/// A gateway answers with a short line. A longer one is given up at the limit, not when its time
/// is over.
#[tokio::test]
async fn an_snpp_gateway_s_answer_is_read_up_to_a_limit() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await?;
        stream.write_all(&[b'2'; 5_000]).await?;
        stream.read(&mut [0]).await
    });
    let settings = SnppSettings {
        use_multi_line_data: false,
        timeout_ms: Some(30_000),
    };
    let refused = loopback_dispatcher()
        .dispatch(&snpp_account(port, settings), "5551234", "Down", false)
        .await
        .err()
        .map(|err| err.to_string())
        .unwrap_or_default();
    assert!(
        refused
            .contains("SNPP: The server's answer was longer than 4\u{a0}KB, so it was not read."),
        "{refused}"
    );
    Ok(())
}

/// Over TLS, an SNPP gateway whose certificate a private CA signed is refused, reached when the
/// account trusts that CA (`customCaPem`), and reached unchecked with `rejectUnauthorized:
/// false`, as Node's `SnppClient` reached it.
#[tokio::test]
async fn an_snpp_gateway_over_tls_is_trusted_by_the_account_s_own_ca() -> TestResult {
    let ca = ou_http_kit::testing::TestCa::new("SNPP private CA").map_err(|err| err.to_string())?;
    let (port, lines) = fake_snpp(
        Some(Arc::new(
            ca.server_config(&["127.0.0.1"])
                .map_err(|err| err.to_string())?,
        )),
        354,
        Duration::ZERO,
    )
    .await?;
    let dispatcher = loopback_dispatcher();
    let over_tls = |custom_ca_pem: Option<String>, reject_unauthorized: Option<bool>| {
        AlternativeProviderConfig {
            use_tls: true,
            custom_ca_pem,
            reject_unauthorized,
            ..snpp_account(port, SnppSettings::default())
        }
    };
    let untrusted = dispatcher
        .dispatch(&over_tls(None, None), "5551234", "Pump warning", false)
        .await
        .err()
        .map(|err| err.to_string())
        .unwrap_or_default();
    assert!(untrusted.contains("TLS handshake failed"), "{untrusted}");
    for account in [over_tls(Some(ca.pem()), None), over_tls(None, Some(false))] {
        let sent = dispatcher
            .dispatch(&account, "5551234", "Pump warning", false)
            .await?;
        assert_eq!(sent.status_code, 250);
    }
    assert_eq!(
        lines_of(&lines)
            .iter()
            .filter(|line| line.as_str() == "SEND")
            .count(),
        2
    );
    Ok(())
}

/// An SNPP account's settings are read as Node's `SnppSmsProvider` read them: switches and
/// numbers written as text too, the CA among the secrets first, the password as written; a
/// port Node refused is refused in its words.
#[tokio::test]
async fn an_snpp_account_s_settings_are_read_as_node_read_them() -> TestResult {
    let cfg = account_with(
        "SNPP",
        json!({
            "host": "pager.internal",
            "port": "4444",
            "loginId": "ops",
            "useTls": "true",
            "useMultiLineData": "true",
            "timeoutMs": "5000",
            "rejectUnauthorized": "false",
            "customCaPem": "config-ca"
        }),
        &json!({ "password": " pass word ", "customCaPem": "secrets-ca" }),
    )?;
    assert_eq!(cfg.kind, TelephonyProviderKind::Snpp);
    assert_eq!(cfg.base_url, "snpp://pager.internal:4444");
    assert!(cfg.use_tls);
    assert_eq!(cfg.api_key, "ops");
    assert_eq!(cfg.api_secret.as_deref(), Some(" pass word "));
    assert_eq!(cfg.custom_ca_pem.as_deref(), Some("secrets-ca"));
    assert_eq!(cfg.reject_unauthorized, Some(false));
    assert_eq!(
        cfg.snpp,
        SnppSettings {
            use_multi_line_data: true,
            timeout_ms: Some(5000),
        }
    );

    let bad_port = account_with(
        "SNPP",
        json!({ "host": "pager.internal", "port": -1 }),
        &json!({}),
    )?;
    let refused = AlternativeTelephonyDispatcher::new()
        .dispatch(&bad_port, "5551234", "Pump warning", false)
        .await
        .err()
        .map(|err| err.to_string())
        .unwrap_or_default();
    assert!(
        refused.contains("SNPP: Port must be an integer between 1 and 65535."),
        "{refused}"
    );
    Ok(())
}

// ============================================================================
// #14108: TwiML Golden Output & Multi-Attempt Speech Fallback
// ============================================================================

#[test]
fn twiml_ssml_goldens_match_node_call_twiml_speech_exact_xml() {
    // 1. Neural voice with SSML enabled: exact XML golden matching CallTwimlSpeech.ts.
    let steps = [
        TwimlStep::SaySpoken {
            message: "OneUptime paging for INC-42 & API <prod>: \u{1b}[31mDown\u{1b}[0m."
                .to_owned(),
            record_number: Some("INC-42".to_owned()),
            code: None,
        },
        TwimlStep::Gather {
            action_url: "https://oneuptime.local/notification/call/gather-input/tl-1?token=abc&x=1"
                .to_owned(),
            num_digits: 1,
            timeout_seconds: 10,
            intro_message: "Press 1 to acknowledge.".to_owned(),
            no_input_message: Some("No input received.".to_owned()),
        },
        TwimlStep::Hangup,
    ];
    let xml = build_twiml_for_call_with_speech(
        &steps,
        &CallSpeechOptions {
            voice: Some("Polly.Joanna-Neural".to_owned()),
            record_number_prefixes: vec!["INC-".to_owned()],
            is_ssml_allowed: true,
            say_number_template: None,
        },
    );
    assert_eq!(
        xml,
        concat!(
            r#"<?xml version="1.0" encoding="UTF-8"?><Response>"#,
            r#"<Say voice="Polly.Joanna-Neural" language="en-US">One Uptime paging for <say-as interpret-as="characters">INC</say-as> 42 &amp; API &lt;prod&gt;: Down.</Say>"#,
            r#"<Gather input="dtmf" numDigits="1" timeout="10" action="https://oneuptime.local/notification/call/gather-input/tl-1?token=abc&amp;x=1" method="POST" finishOnKey="">"#,
            r#"<Say voice="Polly.Joanna-Neural" language="en-US">Press 1 to acknowledge.</Say>"#,
            r#"</Gather>"#,
            r#"<Say voice="Polly.Joanna-Neural" language="en-US">No input received.</Say>"#,
            r#"<Hangup/></Response>"#,
        )
    );

    // 2. Same call with SSML disabled: keeps voice attribute, emits spaced letters.
    let no_ssml = build_twiml_for_call_with_speech(
        &steps[..1],
        &CallSpeechOptions {
            voice: Some("Polly.Joanna-Neural".to_owned()),
            record_number_prefixes: vec!["INC-".to_owned()],
            is_ssml_allowed: false,
            say_number_template: None,
        },
    );
    assert_eq!(
        no_ssml,
        concat!(
            r#"<?xml version="1.0" encoding="UTF-8"?><Response>"#,
            r#"<Say voice="Polly.Joanna-Neural" language="en-US">One Uptime paging for I N C 42 &amp; API &lt;prod&gt;: Down.</Say>"#,
            r#"</Response>"#,
        )
    );

    // 3. Default Twilio account voice (voice: None): bare <Say>, spaced letters, no attributes.
    let default_voice = build_twiml_for_call_with_speech(
        &steps[..1],
        &CallSpeechOptions {
            voice: None,
            record_number_prefixes: vec!["INC-".to_owned()],
            is_ssml_allowed: false,
            say_number_template: None,
        },
    );
    assert_eq!(
        default_voice,
        concat!(
            r#"<?xml version="1.0" encoding="UTF-8"?><Response>"#,
            r#"<Say>One Uptime paging for I N C 42 &amp; API &lt;prod&gt;: Down.</Say>"#,
            r#"</Response>"#,
        )
    );
}

#[test]
fn speech_attempt_order_follows_localized_ssml_to_english_to_default_voice() {
    // German call with Polly.Joanna-Neural -> Vicki SSML, Vicki plain, Joanna SSML, Joanna plain, default.
    let de = build_speech_attempts("de", Some("Polly.Joanna-Neural"), &["INC-".to_owned()]);
    let de_summary: Vec<(Option<&str>, bool)> = de
        .iter()
        .map(|a| (a.voice.as_deref(), a.is_ssml_allowed))
        .collect();
    assert_eq!(
        de_summary,
        vec![
            (Some("Polly.Vicki-Neural"), true),
            (Some("Polly.Vicki-Neural"), false),
            (Some("Polly.Joanna-Neural"), true),
            (Some("Polly.Joanna-Neural"), false),
            (None, false),
        ]
    );

    // Persian ("fa") has no neural voice -> skips localized voice, uses English chosen voice -> default.
    let fa = build_speech_attempts("fa", Some("Polly.Matthew-Neural"), &[]);
    let fa_summary: Vec<(Option<&str>, bool)> = fa
        .iter()
        .map(|a| (a.voice.as_deref(), a.is_ssml_allowed))
        .collect();
    assert_eq!(
        fa_summary,
        vec![
            (Some("Polly.Matthew-Neural"), true),
            (Some("Polly.Matthew-Neural"), false),
            (None, false),
        ]
    );

    // No chosen voice -> single default bare <Say> attempt.
    let bare = build_speech_attempts("en", None, &[]);
    assert_eq!(bare.len(), 1);
    assert_eq!(bare[0].voice, None);
    assert!(!bare[0].is_ssml_allowed);

    // The first one says the letters of a record's number one by one.
    let steps = [TwimlStep::SaySpoken {
        message: "Alert INC-7".to_owned(),
        record_number: Some("INC-7".to_owned()),
        code: None,
    }];
    let first = build_speech_attempts("de", Some("Polly.Joanna-Neural"), &[]);
    let twiml = build_twiml_for_call_with_speech(&steps, &first[0]);
    assert!(twiml.contains(r#"voice="Polly.Vicki-Neural""#));
    assert!(twiml.contains(r#"<say-as interpret-as="characters">INC</say-as> 7"#));

    // Twilio error classifier distinguishes TwiML/voice rejections from recipient/auth failures.
    assert!(is_twilio_twiml_or_voice_error(&TelephonyError::Provider {
        provider: "Twilio".to_owned(),
        status_code: 400,
        message: r#"{"code":12200,"message":"Schema validation warning: SSML invalid"}"#.to_owned(),
    }));
    assert!(!is_twilio_twiml_or_voice_error(&TelephonyError::Provider {
        provider: "Twilio".to_owned(),
        status_code: 400,
        message: r#"{"code":21211,"message":"Invalid 'To' Phone Number"}"#.to_owned(),
    }));
    assert!(!is_twilio_twiml_or_voice_error(&TelephonyError::Provider {
        provider: "Twilio".to_owned(),
        status_code: 401,
        message: "Authenticate".to_owned(),
    }));
}

async fn start_scripted_twilio(
    responses: Vec<(StatusCode, &'static str)>,
) -> Result<(String, Arc<Mutex<Vec<String>>>), Box<dyn std::error::Error>> {
    let queue = Arc::new(Mutex::new(VecDeque::from(responses)));
    let seen_twiml = Arc::new(Mutex::new(Vec::<String>::new()));
    let q = Arc::clone(&queue);
    let seen = Arc::clone(&seen_twiml);

    let app = Router::new().route(
        "/2010-04-01/Accounts/{sid}/Calls.json",
        post(move |body: Bytes| {
            let q = Arc::clone(&q);
            let seen = Arc::clone(&seen);
            async move {
                let twiml = url::form_urlencoded::parse(&body)
                    .find(|(k, _)| k == "Twiml")
                    .map(|(_, v)| v.into_owned())
                    .unwrap_or_default();
                if let Ok(mut guard) = seen.lock() {
                    guard.push(twiml);
                }
                let next = q.lock().ok().and_then(|mut g| g.pop_front()).unwrap_or((
                    StatusCode::INTERNAL_SERVER_ERROR,
                    r#"{"message":"no scripted response"}"#,
                ));
                (next.0, next.1)
            }
        }),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{addr}"), seen_twiml))
}

#[tokio::test]
async fn twilio_make_call_with_speech_fallback_degrades_ssml_to_plain_to_default_voice(
) -> TestResult {
    let (base_url, seen_twiml) = start_scripted_twilio(vec![
        (
            StatusCode::BAD_REQUEST,
            r#"{"code":12200,"message":"Schema validation warning: invalid SSML tag"}"#,
        ),
        (
            StatusCode::BAD_REQUEST,
            r#"{"code":13520,"message":"Unsupported voice Polly.Joanna-Neural"}"#,
        ),
        (StatusCode::CREATED, r#"{"sid":"CA_FALLBACK_OK"}"#),
    ])
    .await?;

    let client = TwilioClient::new("AC123", "tok", "+15550001111", Some(base_url));
    let steps = [TwimlStep::SaySpoken {
        message: "OneUptime alert for INC-42".to_owned(),
        record_number: Some("INC-42".to_owned()),
        code: None,
    }];

    let sid = client
        .make_call_with_speech_fallback(
            "+15550002222",
            &steps,
            "en",
            Some("Polly.Joanna-Neural"),
            &[],
            None,
            None,
        )
        .await?;
    assert_eq!(sid, "CA_FALLBACK_OK");

    let attempts = seen_twiml.lock().map_err(|_| "lock poisoned")?.clone();
    assert_eq!(attempts.len(), 3);
    // Attempt 1: Polly.Joanna-Neural + SSML <say-as>
    assert!(attempts[0].contains(r#"voice="Polly.Joanna-Neural""#));
    assert!(attempts[0].contains(r#"<say-as interpret-as="characters">INC</say-as>"#));
    // Attempt 2: Polly.Joanna-Neural without SSML (spaced letters)
    assert!(attempts[1].contains(r#"voice="Polly.Joanna-Neural""#));
    assert!(attempts[1].contains("I N C 42"));
    assert!(!attempts[1].contains("<say-as"));
    // Attempt 3: Bare default <Say> without voice attribute
    assert!(attempts[2].contains("<Say>One Uptime alert for I N C 42</Say>"));
    assert!(!attempts[2].contains("voice="));
    Ok(())
}

#[tokio::test]
async fn twilio_make_call_does_not_retry_fallback_on_non_twiml_errors_like_invalid_phone(
) -> TestResult {
    let (base_url, seen_twiml) = start_scripted_twilio(vec![
        (
            StatusCode::BAD_REQUEST,
            r#"{"code":21211,"message":"The 'To' number +1bad is not a valid phone number."}"#,
        ),
        (StatusCode::CREATED, r#"{"sid":"CA_SHOULD_NOT_BE_REACHED"}"#),
    ])
    .await?;

    let client = TwilioClient::new("AC123", "tok", "+15550001111", Some(base_url));
    let steps = [TwimlStep::SaySpoken {
        message: "Alert INC-1".to_owned(),
        record_number: Some("INC-1".to_owned()),
        code: None,
    }];

    let err = client
        .make_call(
            "+1bad",
            &steps,
            "en",
            Some("Polly.Joanna-Neural"),
            None,
            None,
        )
        .await;
    assert!(err.is_err());
    assert_eq!(
        seen_twiml.lock().map_err(|_| "lock poisoned")?.len(),
        1,
        "21211 invalid phone must fail immediately without speech fallback retries"
    );
    Ok(())
}

#[tokio::test]
async fn snpp_strips_plus_accepts_2xx_preserves_reason_and_retries_4xx() -> TestResult {
    // 1. Digits-only gateway: rejects '+' with 550 Error, Invalid Pager ID;
    //    answers LOGI with 230 and SEND with 251; first PAGE attempt returns transient 421.
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let seen_pages: Arc<Mutex<Vec<String>>> = Arc::default();
    let kept_pages = Arc::clone(&seen_pages);
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_srv = Arc::clone(&attempts);
    let srv = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let kept = Arc::clone(&kept_pages);
            let count = attempts_srv.fetch_add(1, Ordering::SeqCst) + 1;
            tokio::spawn(async move {
                let mut reader = BufReader::new(stream);
                let _ = reader.get_mut().write_all(b"220 SNPP Ready\r\n").await;
                let mut line = String::new();
                loop {
                    line.clear();
                    let Ok(n) = reader.read_line(&mut line).await else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    let trimmed = line.trim();
                    let upper = trimmed.to_ascii_uppercase();
                    if upper.starts_with("LOGI ") {
                        let _ = reader.get_mut().write_all(b"230 User logged in\r\n").await;
                    } else if let Some(pager) = trimmed.strip_prefix("PAGE ") {
                        if let Ok(mut guard) = kept.lock() {
                            guard.push(pager.to_owned());
                        }
                        if count == 1 {
                            let _ = reader
                                .get_mut()
                                .write_all(b"421 Gateway busy, try again\r\n")
                                .await;
                            break;
                        }
                        if pager.chars().all(|c| c.is_ascii_digit()) {
                            let _ = reader
                                .get_mut()
                                .write_all(b"250 Pager ID Accepted\r\n")
                                .await;
                        } else {
                            let _ = reader
                                .get_mut()
                                .write_all(b"550 Error, Invalid Pager ID\r\n")
                                .await;
                        }
                    } else if upper.starts_with("MESS ") {
                        let _ = reader.get_mut().write_all(b"250 Message OK\r\n").await;
                    } else if upper == "SEND" {
                        let _ = reader.get_mut().write_all(b"251 Message queued\r\n").await;
                    } else if upper == "QUIT" {
                        let _ = reader.get_mut().write_all(b"221 Bye\r\n").await;
                        break;
                    }
                }
            });
        }
    });

    let dispatcher = loopback_dispatcher();
    let cfg = snpp_account(port, SnppSettings::default());

    let res = dispatcher
        .dispatch(&cfg, "+14155550201", "Disk full", false)
        .await?;
    assert_eq!(res.status_code, 251);
    assert_eq!(attempts.load(Ordering::SeqCst), 2, "421 must be retried");
    assert_eq!(
        lines_of(&seen_pages),
        vec!["14155550201", "14155550201"],
        "leading '+' must be stripped on PAGE"
    );

    // 2. Permanent 550 preserves the gateway's reason text verbatim.
    let rej = dispatcher
        .dispatch(&cfg, "not-digits", "Disk full", false)
        .await;
    let err = rej.err().ok_or("expected 550 error")?;
    assert_eq!(
        err.to_string(),
        "SNPP PAGE rejected: 550 Error, Invalid Pager ID"
    );

    srv.abort();
    Ok(())
}
