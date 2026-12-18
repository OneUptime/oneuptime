//! Twilio Voice SSML (`<say-as>`, `<break>`, `is_ssml_voice`, spaced-letter
//! fallback, `CALL_VOICES` / `CALL_LANGUAGE_VOICES`) and live loopback TCP
//! SMPP v3.4 + RFC 1861 SNPP tests (#13851).

use axum::body::Bytes;
use axum::http::StatusCode;
use axum::routing::post;
use axum::Router;
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::smpp_snpp::{
    decode_smpp_pdu, encode_smpp_message_body, encode_snpp_data_block, parse_snpp_response_line,
    SmppCommandId, SMPP_HEADER_LENGTH, SMPP_STATUS_ROK,
};
use ou_notifications::{
    build_first_spoken_twiml, build_plivo_voice_xml, build_polly_ssml, build_speech_attempts,
    build_telnyx_texml, build_twiml_for_call_with_speech, get_call_voice,
    get_call_voice_for_language, is_ssml_voice, is_twilio_twiml_or_voice_error,
    resolve_polly_voice_id, AlternativeProviderConfig, AlternativeTelephonyDispatcher,
    CallSpeechOptions, TelephonyError, TelephonyProviderKind, TwilioClient, TwimlStep,
    CALL_LANGUAGE_VOICES, CALL_VOICES,
};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error>>;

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
    let (dc_ascii, _) = encode_smpp_message_body("hello");
    assert_eq!(dc_ascii, 0x00);
    let (dc_ucs2, bytes_ucs2) = encode_smpp_message_body("Alert 🚨");
    assert_eq!(dc_ucs2, 0x08);
    assert!(bytes_ucs2.len() > "Alert ".len() * 2);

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

    // build_first_spoken_twiml returns the first fitting attempt.
    let (twiml, chosen) = build_first_spoken_twiml(
        &[TwimlStep::SaySpoken {
            message: "Alert INC-7".to_owned(),
            record_number: Some("INC-7".to_owned()),
            code: None,
        }],
        "de",
        Some("Polly.Joanna-Neural"),
        &[],
    );
    assert_eq!(chosen.voice.as_deref(), Some("Polly.Vicki-Neural"));
    assert!(chosen.is_ssml_allowed);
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
