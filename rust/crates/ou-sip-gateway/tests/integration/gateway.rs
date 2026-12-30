//! The gateway's tests, ported from `Tests/SipVoiceGateway.test.ts`: the
//! codecs, DTMF, SDP, SIP and Digest units, the speech engine and the HMAC
//! helpers, then the control API end to end against PBXs on loopback (a UDP
//! call with a 401 Digest challenge and an RFC 4733 key, in-band DTMF, and
//! SIP over TCP with an asynchronous call that is busy).
use crate::common;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

use crate::common::telephone_system::{Phone, TelephoneSystem};
use crate::common::{
    eventually, get_json, port_of, post_json, recv_from, reply, udp, verify_digest, HttpRecorder,
    Shared, TestResult,
};
use ou_sip_gateway::digest::{
    build_sip_digest_authorization, parse_sip_digest_challenge, DigestAlgorithm, DigestAnswerInput,
};
use ou_sip_gateway::g711::{
    alaw_to_linear, decode_alaw, decode_mulaw, encode_alaw, encode_mulaw, generate_dtmf_tone_pcm16,
    generate_sine_tone_pcm16, linear_to_alaw, linear_to_mulaw, mulaw_to_linear,
    parse_wav_to_pcm16_mono8k,
};
use ou_sip_gateway::goertzel::{detect_dtmf_from_pcm16, GoertzelDtmfStream};
use ou_sip_gateway::rtp::{encode_rfc4733_event_packet, encode_rtp_packet, Rfc4733Event};
use ou_sip_gateway::sdp::{build_sdp_offer, parse_sdp_answer, NegotiatedCodec, SdpOfferInput};
use ou_sip_gateway::server::{GatewayServerConfig, SipVoiceGatewayServer};
use ou_sip_gateway::sip_message::{
    extract_sip_stream_messages, extract_tag_from_header, parse_cseq_header, parse_sip_message,
    serialize_sip_response,
};
use ou_sip_gateway::tts::{Speech, TtsBackendKind, TtsEngine, TtsEngineConfig, TtsPreference};
use ou_sip_gateway::{sign_gateway_body, verify_gateway_signature};

const SECRET: &str = "air-gapped-gateway-secret-123";

fn wav_buffer(sample_rate: u32, channels: u16, frames: &[Vec<i16>]) -> Vec<u8> {
    let bytes_per_sample = 2_u32;
    let data_size = frames.len() as u32 * u32::from(channels) * bytes_per_sample;
    let mut buf = Vec::with_capacity(44 + data_size as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&(36 + data_size).to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16_u32.to_le_bytes());
    buf.extend_from_slice(&1_u16.to_le_bytes());
    buf.extend_from_slice(&channels.to_le_bytes());
    buf.extend_from_slice(&sample_rate.to_le_bytes());
    buf.extend_from_slice(&(sample_rate * u32::from(channels) * bytes_per_sample).to_le_bytes());
    buf.extend_from_slice(&(channels * 2).to_le_bytes());
    buf.extend_from_slice(&16_u16.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_size.to_le_bytes());
    for frame in frames {
        for channel in 0..usize::from(channels) {
            buf.extend_from_slice(
                &frame
                    .get(channel)
                    .copied()
                    .unwrap_or_default()
                    .to_le_bytes(),
            );
        }
    }
    buf
}

#[test]
fn g711_round_trips_mulaw_and_alaw_accurately() {
    for sample in [-24_000, -8000, -1000, -100, 0, 100, 1000, 8000, 24_000] {
        let mu = mulaw_to_linear(linear_to_mulaw(sample));
        let a = alaw_to_linear(linear_to_alaw(sample));
        let tolerance = f64::from(sample.abs()).mul_add(0.08, 0.0).max(48.0);
        assert!(
            f64::from((mu - sample).abs()) <= tolerance,
            "{sample} -> {mu}"
        );
        assert!(
            f64::from((a - sample).abs()) <= tolerance,
            "{sample} -> {a}"
        );
    }
    let pcm = generate_sine_tone_pcm16(20.0, 440.0, 8000.0, 12_000.0);
    assert_eq!(decode_mulaw(&encode_mulaw(&pcm)).len(), pcm.len());
    assert_eq!(decode_alaw(&encode_alaw(&pcm)).len(), pcm.len());
}

#[test]
fn a_16khz_stereo_wav_reads_as_8khz_mono() -> TestResult {
    let frames: Vec<Vec<i16>> = (0..320)
        .map(|i| {
            let value = (10_000.0
                * (2.0 * std::f64::consts::PI * 440.0 * f64::from(i) / 16_000.0).sin())
            .round() as i16;
            vec![value, value]
        })
        .collect();
    let pcm = parse_wav_to_pcm16_mono8k(&wav_buffer(16_000, 2, &frames))?;
    assert_eq!(pcm.len(), 160);
    assert!((i32::from(pcm[10]) - i32::from(frames[20][0])).abs() < 10);
    let invalid = parse_wav_to_pcm16_mono8k(b"not-a-wav");
    assert_eq!(
        invalid.err().map(|e| e.to_string()).as_deref(),
        Some("Invalid WAV header.")
    );
    Ok(())
}

#[test]
fn goertzel_finds_the_12_keys_raw_and_through_mulaw_and_alaw() -> TestResult {
    for digit in ["1", "2", "3", "4", "5", "6", "7", "8", "9", "*", "0", "#"] {
        let key = digit.chars().next();
        let raw = generate_dtmf_tone_pcm16(digit, 60.0, 8000.0)?;
        assert_eq!(detect_dtmf_from_pcm16(&raw, 8000.0), key, "{digit}");
        assert_eq!(
            detect_dtmf_from_pcm16(&decode_mulaw(&encode_mulaw(&raw)), 8000.0),
            key,
            "{digit}"
        );
        assert_eq!(
            detect_dtmf_from_pcm16(&decode_alaw(&encode_alaw(&raw)), 8000.0),
            key,
            "{digit}"
        );
    }
    Ok(())
}

#[test]
fn goertzel_rejects_silence_and_one_tone_and_takes_a_key_once() -> TestResult {
    assert_eq!(detect_dtmf_from_pcm16(&[0; 160], 8000.0), None);
    assert_eq!(
        detect_dtmf_from_pcm16(
            &generate_sine_tone_pcm16(60.0, 440.0, 8000.0, 10_000.0),
            8000.0
        ),
        None
    );
    assert_eq!(detect_dtmf_from_pcm16(&[0; 40], 8000.0), None);

    let mut stream = GoertzelDtmfStream::new(2);
    let tone = generate_dtmf_tone_pcm16("1", 20.0, 8000.0)?;
    let silence = vec![0_i16; 160];
    assert_eq!(stream.push_frame(&tone, 8000.0), None);
    assert_eq!(stream.push_frame(&tone, 8000.0), Some('1'));
    assert_eq!(stream.push_frame(&tone, 8000.0), None);
    assert_eq!(stream.push_frame(&silence, 8000.0), None);
    assert_eq!(stream.push_frame(&tone, 8000.0), None);
    assert_eq!(stream.push_frame(&tone, 8000.0), Some('1'));
    Ok(())
}

#[test]
fn sdp_offers_and_reads_pcmu_pcma_and_telephone_event_answers() -> TestResult {
    let offer = build_sdp_offer(&SdpOfferInput {
        local_ip: "10.0.0.5".to_string(),
        local_rtp_port: 10_020,
        session_id: Some("12345".to_string()),
        ..SdpOfferInput::default()
    });
    assert!(offer.contains("c=IN IP4 10.0.0.5"));
    assert!(offer.contains("m=audio 10020 RTP/AVP 0 8 101"));
    assert!(offer.contains("a=rtpmap:101 telephone-event/8000"));

    let pcma = parse_sdp_answer(
        &[
            "v=0",
            "o=pbx 1 1 IN IP4 192.168.1.50",
            "s=-",
            "c=IN IP4 192.168.1.50",
            "t=0 0",
            "m=audio 22400 RTP/AVP 8 0 96",
            "a=rtpmap:8 PCMA/8000",
            "a=rtpmap:96 telephone-event/8000",
        ]
        .join("\r\n"),
    )?;
    assert_eq!(pcma.remote_ip, "192.168.1.50");
    assert_eq!(pcma.remote_rtp_port, 22_400);
    assert_eq!(pcma.codec, NegotiatedCodec::Pcma);
    assert_eq!(pcma.codec_payload_type, 8);
    assert_eq!(pcma.telephone_event_payload_type, Some(96));
    assert_eq!(pcma.media_protocol, "RTP/AVP");
    assert!(!pcma.is_srtp);
    assert!(pcma.crypto_attributes.is_empty());

    let no_dtmf = parse_sdp_answer("v=0\r\nc=IN IP4 127.0.0.1\r\nm=audio 18000 RTP/AVP 0")?;
    assert_eq!(no_dtmf.codec, NegotiatedCodec::Pcmu);
    assert_eq!(no_dtmf.telephone_event_payload_type, None);
    Ok(())
}

#[test]
fn compact_headers_and_coalesced_or_split_tcp_streams() -> TestResult {
    let msg1 = serialize_sip_response(
        180,
        "Ringing",
        &[
            ("v", "SIP/2.0/TCP 127.0.0.1:5060;branch=z9hG4bK1"),
            ("f", "<sip:100@pbx.local>;tag=abc"),
            ("t", "<sip:200@pbx.local>;tag=xyz"),
            ("i", "call-42@pbx.local"),
            ("CSeq", "1 INVITE"),
        ],
        None,
    );
    let msg2 = serialize_sip_response(
        200,
        "OK",
        &[
            ("Via", "SIP/2.0/TCP 127.0.0.1:5060;branch=z9hG4bK1"),
            ("Call-ID", "call-42@pbx.local"),
            ("CSeq", "1 INVITE"),
        ],
        Some("v=0\r\nc=IN IP4 127.0.0.1\r\n"),
    );
    let mut combined = b"\r\n\r\n".to_vec();
    combined.extend_from_slice(&msg1);
    combined.extend_from_slice(&msg2);

    let split_at = msg1.len() + 15;
    let (first, remainder) = extract_sip_stream_messages(&combined[..split_at]);
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].status_code, Some(180));
    assert_eq!(first[0].header("call-id"), Some("call-42@pbx.local"));
    assert_eq!(extract_tag_from_header(first[0].header("to")), "xyz");
    assert_eq!(
        parse_cseq_header(first[0].header("cseq")),
        Some((1, "INVITE".to_string()))
    );

    let mut rest = remainder;
    rest.extend_from_slice(&combined[split_at..]);
    let (second, remainder) = extract_sip_stream_messages(&rest);
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].status_code, Some(200));
    assert!(second[0].body.contains("c=IN IP4 127.0.0.1"));
    assert!(remainder.is_empty());
    Ok(())
}

#[test]
fn md5_and_sha256_digest_answers_are_right() -> TestResult {
    let md5 = parse_sip_digest_challenge(
        r#"Digest realm="asterisk", nonce="deadbeef", qop="auth,auth-int", opaque="op1", algorithm=MD5"#,
    )?;
    assert_eq!(md5.algorithm, DigestAlgorithm::Md5);
    let answer = build_sip_digest_authorization(&DigestAnswerInput {
        challenge: &md5,
        username: "1001",
        password: "secret",
        method: "INVITE",
        uri: "sip:+15551234567@asterisk",
        nc: Some("00000001"),
        cnonce: Some("11223344"),
    });
    let ha1 = common::digest_hex(false, "1001:asterisk:secret");
    let ha2 = common::digest_hex(false, "INVITE:sip:+15551234567@asterisk");
    let expected = common::digest_hex(
        false,
        &format!("{ha1}:deadbeef:00000001:11223344:auth:{ha2}"),
    );
    assert!(
        answer.contains(&format!("response=\"{expected}\"")),
        "{answer}"
    );
    assert!(answer.contains("opaque=\"op1\""));

    let sha = parse_sip_digest_challenge(
        r#"Digest realm="cucm.corp", nonce="nonce99", algorithm=SHA-256"#,
    )?;
    let answer = build_sip_digest_authorization(&DigestAnswerInput {
        challenge: &sha,
        username: "svc",
        password: "pw",
        method: "INVITE",
        uri: "sip:5000@cucm.corp",
        nc: None,
        cnonce: None,
    });
    let ha1 = common::digest_hex(true, "svc:cucm.corp:pw");
    let ha2 = common::digest_hex(true, "INVITE:sip:5000@cucm.corp");
    let expected = common::digest_hex(true, &format!("{ha1}:nonce99:{ha2}"));
    assert!(
        answer.contains(&format!("response=\"{expected}\"")),
        "{answer}"
    );
    assert!(answer.contains("algorithm=SHA-256"));
    Ok(())
}

#[tokio::test]
async fn tts_lists_paired_piper_models_picks_by_language_and_speaks_a_tone() -> TestResult {
    let dir = tempfile::tempdir()?;
    for name in [
        "en_US-lessac-medium",
        "de_DE-thorsten-low",
        "fr_FR-siwis-medium",
    ] {
        std::fs::write(dir.path().join(format!("{name}.onnx")), "mock")?;
        std::fs::write(dir.path().join(format!("{name}.onnx.json")), "{}")?;
    }
    let tts = TtsEngine::new(TtsEngineConfig {
        engine_preference: TtsPreference::Only(TtsBackendKind::Synthetic),
        piper_voices_dir: Some(dir.path().to_string_lossy().into_owned()),
        ..TtsEngineConfig::default()
    });
    let info = tts.inspect();
    assert_eq!(info.active_engine, Some(TtsBackendKind::Synthetic));
    assert_eq!(
        info.piper_voices,
        vec![
            "de_DE-thorsten-low.onnx",
            "en_US-lessac-medium.onnx",
            "fr_FR-siwis-medium.onnx"
        ]
    );
    assert!(info.orphaned_piper_voices.is_empty());
    assert_eq!(info.warning, None);

    let model = |language: &str| {
        tts.resolve_piper_model(Some(language))
            .and_then(|path| {
                std::path::Path::new(&path)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
            })
            .unwrap_or_default()
    };
    assert_eq!(model("fr-FR"), "fr_FR-siwis-medium.onnx");
    assert_eq!(model("fr"), "fr_FR-siwis-medium.onnx");
    assert_eq!(model("de-DE"), "de_DE-thorsten-low.onnx");
    assert_eq!(model("ja-JP"), "", "no voice reads another's language");

    let speech = Speech {
        text: "Critical database alert",
        language: Some("en-US"),
        english: None,
    };
    let pcm = tts.speak(&speech).await?.samples;
    assert!(pcm.len() >= 1600, "{}", pcm.len());
    Ok(())
}

#[test]
fn tts_reports_orphaned_models_a_missing_piper_and_a_piper_it_cannot_use() -> TestResult {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir()?;
    let bin = tempfile::tempdir()?;
    let fake_piper = bin.path().join("piper");
    std::fs::write(&fake_piper, "#!/bin/sh\nexit 0\n")?;
    std::fs::set_permissions(&fake_piper, std::fs::Permissions::from_mode(0o755))?;
    let fake_piper = fake_piper.to_string_lossy().into_owned();
    let voices = dir.path().to_string_lossy().into_owned();
    let engine = |preference: TtsPreference, piper: &str| {
        TtsEngine::new(TtsEngineConfig {
            engine_preference: preference,
            piper_binary: Some(piper.to_string()),
            piper_voices_dir: Some(voices.clone()),
            espeak_binary: Some("/nonexistent-espeak-binary".to_string()),
        })
    };

    // 1. A model without its .onnx.json.
    std::fs::write(dir.path().join("fr_FR-orphan.onnx"), "mock")?;
    let info = engine(TtsPreference::Auto, &fake_piper).inspect();
    assert!(info.piper_binary_available);
    assert!(info.piper_voices.is_empty());
    assert_eq!(info.orphaned_piper_voices, vec!["fr_FR-orphan.onnx"]);
    assert_eq!(info.active_engine, None);
    assert!(info
        .warning
        .unwrap_or_default()
        .to_lowercase()
        .contains("missing paired .onnx.json"));

    // 2. TTS_ENGINE=piper with no model and its pair.
    let info = engine(TtsPreference::Only(TtsBackendKind::Piper), &fake_piper).inspect();
    assert_eq!(info.active_engine, None);
    let warning = info.warning.unwrap_or_default();
    assert!(
        warning.contains("TTS_ENGINE=piper requested") && warning.contains("no valid .onnx"),
        "{warning}"
    );

    // 3. A model, its pair and a Piper: Piper speaks.
    std::fs::write(dir.path().join("fr_FR-siwis-medium.onnx"), "mock")?;
    std::fs::write(dir.path().join("fr_FR-siwis-medium.onnx.json"), "{}")?;
    let info = engine(TtsPreference::Auto, &fake_piper).inspect();
    assert_eq!(info.active_engine, Some(TtsBackendKind::Piper));
    assert!(info.piper_binary_available);
    assert_eq!(info.piper_voices, vec!["fr_FR-siwis-medium.onnx"]);
    assert_eq!(info.orphaned_piper_voices, vec!["fr_FR-orphan.onnx"]);
    assert!(info
        .warning
        .unwrap_or_default()
        .contains("fr_FR-orphan.onnx"));

    // 4. Models, and no Piper to run them.
    let info = engine(TtsPreference::Auto, "/nonexistent-piper-binary").inspect();
    assert!(!info.piper_binary_available);
    assert_eq!(info.active_engine, None);
    assert!(info
        .warning
        .unwrap_or_default()
        .to_lowercase()
        .contains("binary is not available on path"));

    // 5. TTS_ENGINE=piper, and no Piper.
    let info = engine(
        TtsPreference::Only(TtsBackendKind::Piper),
        "/nonexistent-piper-binary",
    )
    .inspect();
    assert!(!info.piper_binary_available);
    let warning = info.warning.unwrap_or_default();
    assert!(
        warning.contains("TTS_ENGINE=piper requested") && warning.contains("binary is unavailable"),
        "{warning}"
    );
    Ok(())
}

#[tokio::test]
async fn piper_speaks_and_a_failing_piper_falls_back() -> TestResult {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join("en_US-test.onnx"), "mock")?;
    std::fs::write(dir.path().join("en_US-test.onnx.json"), "{}")?;
    let bin = tempfile::tempdir()?;
    // A Piper that writes the WAV it is asked for: 0.5 s of 16 kHz samples, all 1000.
    let wav_path = bin.path().join("voice.wav");
    let frames: Vec<Vec<i16>> = (0..8000).map(|_| vec![1000]).collect();
    std::fs::write(&wav_path, wav_buffer(16_000, 1, &frames))?;
    let piper = bin.path().join("piper");
    std::fs::write(
        &piper,
        format!(
            "#!/bin/sh\nwhile [ $# -gt 0 ]; do case \"$1\" in --output_file) out=\"$2\"; shift;; esac; shift; done\ncat > /dev/null\ncp '{}' \"$out\"\n",
            wav_path.display()
        ),
    )?;
    std::fs::set_permissions(&piper, std::fs::Permissions::from_mode(0o755))?;
    let failing = bin.path().join("failing-piper");
    std::fs::write(&failing, "#!/bin/sh\necho boom >&2\nexit 3\n")?;
    std::fs::set_permissions(&failing, std::fs::Permissions::from_mode(0o755))?;

    let engine = |binary: &std::path::Path| {
        TtsEngine::new(TtsEngineConfig {
            engine_preference: TtsPreference::Auto,
            piper_binary: Some(binary.to_string_lossy().into_owned()),
            piper_voices_dir: Some(dir.path().to_string_lossy().into_owned()),
            espeak_binary: Some("/nonexistent-espeak-binary".to_string()),
        })
    };
    let hello = Speech {
        text: "Hello",
        language: Some("en-US"),
        english: None,
    };
    let spoken = engine(&piper).speak(&hello).await?.samples;
    assert_eq!(spoken.len(), 4000);
    assert!(spoken.iter().all(|sample| *sample == 1000));

    // Piper fails: what it said.
    let why = engine(&failing).speak(&hello).await.err();
    assert_eq!(
        why.ok_or("a voice that fails says nothing")?.to_string(),
        "The gateway could not speak: Piper exited with code 3 and said: boom"
    );
    let leftovers: Vec<_> = std::fs::read_dir(std::env::temp_dir())?
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("oneuptime-piper-")
        })
        .collect();
    assert!(leftovers.is_empty(), "temporary WAVs left: {leftovers:?}");
    Ok(())
}

#[test]
fn hmac_bodies_are_signed_and_checked() {
    let body = r#"{"to":"+15550001"}"#;
    let signature = sign_gateway_body(body, "s3cr3t");
    assert!(verify_gateway_signature(
        body,
        Some(&signature),
        Some("s3cr3t")
    ));
    assert!(!verify_gateway_signature(
        body,
        Some(&signature),
        Some("wrong")
    ));
    assert!(!verify_gateway_signature(
        body,
        Some("invalid"),
        Some("s3cr3t")
    ));
    assert!(!verify_gateway_signature(body, None, None));
    assert!(!verify_gateway_signature(body, None, Some("")));
    assert!(verify_gateway_signature(
        body,
        Some(&format!("  {signature} ")),
        Some("s3cr3t")
    ));
    assert!(!verify_gateway_signature(
        body,
        Some(&signature.to_uppercase()),
        Some("s3cr3t")
    ));
}

async fn gateway(
    secret: Option<&str>,
    tts: TtsPreference,
    voices: Option<String>,
) -> Result<(SipVoiceGatewayServer, String), common::TestError> {
    let server = SipVoiceGatewayServer::new(GatewayServerConfig {
        port: 0,
        host: Some("127.0.0.1".to_string()),
        gateway_secret: secret.map(str::to_string),
        tts_engine: tts,
        piper_voices_dir: voices,
        ..GatewayServerConfig::default()
    });
    let port = server.start().await?;
    Ok((server, format!("http://127.0.0.1:{port}")))
}

#[tokio::test]
async fn serves_healthz_and_voices_and_refuses_bad_signatures_and_missing_fields() -> TestResult {
    let (server, url) = gateway(
        Some(SECRET),
        TtsPreference::Only(TtsBackendKind::Synthetic),
        None,
    )
    .await?;

    let (status, health) = get_json(&format!("{url}/healthz")).await?;
    assert_eq!(status, 200);
    assert_eq!(health["ok"], true);
    assert_eq!(health["service"], "oneuptime-sip-voice-gateway");
    assert_eq!(health["ttsEngine"], "synthetic");
    assert!(health["piperBinaryAvailable"].is_boolean());
    assert_eq!(health["inboundSipEnabled"], false);
    assert_eq!(health["srtpMode"], "off");
    assert_eq!(
        health["sipRegistration"],
        json!({"state": "disabled", "consecutiveFailures": 0, "degraded": false})
    );

    let (status, voices) = get_json(&format!("{url}/voices")).await?;
    assert_eq!(status, 200);
    assert_eq!(voices["activeEngine"], "synthetic");
    assert!(voices["piperBinaryAvailable"].is_boolean());
    assert!(voices["orphanedPiperVoices"].is_array());

    // /voices and /healthz name a model that has no .onnx.json.
    let orphans = tempfile::tempdir()?;
    std::fs::write(orphans.path().join("fr_FR-broken.onnx"), "partial")?;
    let (diagnosed, diagnosed_url) = gateway(
        None,
        TtsPreference::Only(TtsBackendKind::Piper),
        Some(orphans.path().to_string_lossy().into_owned()),
    )
    .await?;
    let (_, voices) = get_json(&format!("{diagnosed_url}/voices")).await?;
    assert_eq!(voices["orphanedPiperVoices"], json!(["fr_FR-broken.onnx"]));
    assert!(voices["warning"]
        .as_str()
        .unwrap_or_default()
        .contains("fr_FR-broken.onnx"));
    let (_, health) = get_json(&format!("{diagnosed_url}/healthz")).await?;
    assert!(health["ttsWarning"]
        .as_str()
        .unwrap_or_default()
        .contains("fr_FR-broken.onnx"));
    diagnosed.stop().await;

    let body = json!({"to": "+15551234", "message": "Test"});
    assert_eq!(post_json(&format!("{url}/call"), &body, None).await?.0, 403);
    assert_eq!(
        post_json(&format!("{url}/call"), &body, Some("wrong-secret"))
            .await?
            .0,
        403
    );
    let (status, answer) = post_json(
        &format!("{url}/call"),
        &json!({"to": "+15551234"}),
        Some(SECRET),
    )
    .await?;
    assert_eq!(status, 400);
    assert_eq!(
        answer,
        json!({"ok": false, "error": "Both \"to\" and \"message\" are required."})
    );

    // What Node answered the rest with.
    let (status, answer) = get_json(&format!("{url}/unknown")).await?;
    assert_eq!(
        (status, answer),
        (404, json!({"ok": false, "error": "Not Found"}))
    );
    let raw = "{not json";
    let response = common::http()?
        .post(format!("{url}/call"))
        .header("X-OneUptime-Signature", sign_gateway_body(raw, SECRET))
        .body(raw)
        .send()
        .await?;
    assert_eq!(response.status().as_u16(), 400);
    assert_eq!(
        response.json::<Value>().await?,
        json!({"ok": false, "error": "Invalid JSON payload."})
    );
    let (status, answer) = post_json(&format!("{url}/test"), &json!({}), Some(SECRET)).await?;
    assert_eq!(
        (status, answer),
        (
            500,
            json!({"ok": false, "error": "SIP PBX host is not configured."})
        )
    );
    let (status, _) = post_json(&format!("{url}/other"), &json!({}), Some(SECRET)).await?;
    assert_eq!(status, 404);
    let big = "x".repeat(1024 * 1024 + 1);
    let response = common::http()?
        .post(format!("{url}/call"))
        .body(big)
        .send()
        .await?;
    assert_eq!(response.status().as_u16(), 413);
    assert_eq!(
        response.json::<Value>().await?,
        json!({"ok": false, "error": "Request body exceeds 1 MB limit."})
    );

    server.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_udp_call_answers_a_401_plays_g711_takes_rfc4733_1_and_posts_signed_callbacks(
) -> TestResult {
    let callbacks = HttpRecorder::start().await?;
    let (server, url) = gateway(
        Some(SECRET),
        TtsPreference::Only(TtsBackendKind::Synthetic),
        None,
    )
    .await?;

    let pbx = udp().await?;
    let rtp = udp().await?;
    let pbx_rtp_port = port_of(&rtp)?;
    let received_rtp: Arc<Shared<Vec<Vec<u8>>>> = Shared::new(Vec::new());
    let client_rtp: Arc<Shared<Option<std::net::SocketAddr>>> = Shared::new(None);
    let methods: Arc<Shared<Vec<String>>> = Shared::new(Vec::new());
    let digest_verified = Arc::new(AtomicBool::new(false));

    let rtp_task = {
        let (rtp, received_rtp, client_rtp) = (
            Arc::clone(&rtp),
            Arc::clone(&received_rtp),
            Arc::clone(&client_rtp),
        );
        tokio::spawn(async move {
            let mut dtmf_sent = false;
            while let Some((packet, _)) = recv_from(&rtp, Duration::from_secs(30)).await {
                received_rtp.update(|packets| packets.push(packet));
                if let (false, Some(to)) = (dtmf_sent, client_rtp.get()) {
                    if received_rtp.get().len() >= 3 {
                        dtmf_sent = true;
                        if let Ok(dtmf) = encode_rfc4733_event_packet(&Rfc4733Event {
                            payload_type: 101,
                            digit: "1",
                            end_of_event: true,
                            volume: None,
                            duration: None,
                            sequence_number: 1,
                            timestamp: 1600,
                            ssrc: 0xdead_beef,
                        }) {
                            let _ = rtp.send_to(&dtmf, to).await;
                        }
                    }
                }
            }
        })
    };

    let realm = "pbx.airgap.local";
    let nonce = "nonce-401-xyz";
    let pbx_task = {
        let (pbx, client_rtp, methods, digest_verified) = (
            Arc::clone(&pbx),
            Arc::clone(&client_rtp),
            Arc::clone(&methods),
            Arc::clone(&digest_verified),
        );
        tokio::spawn(async move {
            while let Some((buf, from)) = recv_from(&pbx, Duration::from_secs(30)).await {
                let Ok(msg) = parse_sip_message(&buf) else {
                    continue;
                };
                let Some(method) = msg.method.clone() else {
                    continue;
                };
                methods.update(|seen| seen.push(method.clone()));
                let to = msg.header("to").unwrap_or_default().to_string();
                if method == "INVITE" {
                    let Some(auth) = msg.header("authorization").map(str::to_string) else {
                        let challenge = format!("Digest realm=\"{realm}\", nonce=\"{nonce}\", qop=\"auth\", algorithm=MD5");
                        let _ = pbx
                            .send_to(
                                &reply(
                                    &msg,
                                    401,
                                    "Unauthorized",
                                    &format!("{to};tag=pbx401"),
                                    &[("WWW-Authenticate", &challenge)],
                                    None,
                                ),
                                from,
                            )
                            .await;
                        continue;
                    };
                    let uri = msg.request_uri.clone().unwrap_or_default();
                    digest_verified.store(
                        verify_digest(
                            &auth,
                            false,
                            "oneuptime-trunk",
                            "pbx-trunk-pass",
                            realm,
                            nonce,
                            "INVITE",
                            &uri,
                            true,
                        ),
                        Ordering::SeqCst,
                    );
                    if let Ok(offer) = parse_sdp_answer(&msg.body) {
                        client_rtp.set(
                            format!("{}:{}", offer.remote_ip, offer.remote_rtp_port)
                                .parse()
                                .ok(),
                        );
                    }
                    let tagged = format!("{to};tag=pbx200");
                    let _ = pbx
                        .send_to(&reply(&msg, 180, "Ringing", &tagged, &[], None), from)
                        .await;
                    let sdp = [
                        "v=0".to_string(),
                        "o=mockpbx 1 1 IN IP4 127.0.0.1".to_string(),
                        "s=MockPBX".to_string(),
                        "c=IN IP4 127.0.0.1".to_string(),
                        "t=0 0".to_string(),
                        format!("m=audio {pbx_rtp_port} RTP/AVP 0 101"),
                        "a=rtpmap:0 PCMU/8000".to_string(),
                        "a=rtpmap:101 telephone-event/8000".to_string(),
                        "a=fmtp:101 0-15".to_string(),
                        String::new(),
                    ]
                    .join("\r\n");
                    let _ = pbx
                        .send_to(
                            &reply(
                                &msg,
                                200,
                                "OK",
                                &tagged,
                                &[("Content-Type", "application/sdp")],
                                Some(&sdp),
                            ),
                            from,
                        )
                        .await;
                } else if method == "BYE" {
                    let _ = pbx
                        .send_to(&reply(&msg, 200, "OK", &to, &[], None), from)
                        .await;
                }
            }
        })
    };

    let (status, answer) = post_json(
        &format!("{url}/call"),
        &json!({
            "callId": "call-udp-e2e-1",
            "to": "+15559876543",
            "from": "+15550001111",
            "message": "Critical production database outage. Press 1 to acknowledge.",
            "sync": true,
            "frameIntervalMs": 5,
            "dtmfTimeoutMs": 1500,
            "actions": {
                "1": format!("{}/action/ack", callbacks.base_url),
                "2": format!("{}/action/escalate", callbacks.base_url),
            },
            "statusCallbackUrl": format!("{}/status", callbacks.base_url),
            "sip": {
                "pbxHost": "127.0.0.1",
                "pbxPort": port_of(&pbx)?,
                "transport": "udp",
                "domain": realm,
                "username": "oneuptime-trunk",
                "password": "pbx-trunk-pass",
            },
        }),
        Some(SECRET),
    )
    .await?;

    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["ok"], true);
    assert_eq!(answer["callId"], "call-udp-e2e-1");
    assert_eq!(answer["outcome"], "answered");
    assert_eq!(answer["sipStatusCode"], 200);
    assert_eq!(answer["dtmfDigit"], "1");
    assert_eq!(
        answer["statusMessage"],
        "Call answered; callee pressed DTMF 1."
    );
    assert!(answer["durationSeconds"].as_u64().unwrap_or_default() >= 1);
    // The keys of Node's answer, in its order.
    let keys: Vec<&String> = answer
        .as_object()
        .map(|o| o.keys().collect())
        .unwrap_or_default();
    assert_eq!(keys.len(), 7, "{answer}");

    assert!(digest_verified.load(Ordering::SeqCst));
    assert!(
        eventually(Duration::from_secs(2), || methods
            .get()
            .contains(&"BYE".to_string()))
        .await
    );
    let seen = methods.get();
    assert!(
        seen.contains(&"INVITE".to_string()) && seen.contains(&"ACK".to_string()),
        "{seen:?}"
    );

    let packets = received_rtp.get();
    assert!(packets.len() >= 3);
    assert_eq!(packets[0].len(), 172);
    assert_eq!((packets[0][0] >> 6) & 0x03, 2);
    assert_eq!(packets[0][1] & 0x7f, 0);
    // The first frame carries the marker.
    assert_eq!(packets[0][1] & 0x80, 0x80);

    let ack = callbacks
        .wait_for("/action/ack", Duration::from_secs(2))
        .await
        .ok_or("no ack callback")?;
    assert!(verify_gateway_signature(
        &ack.raw_body,
        ack.signature.as_deref(),
        Some(SECRET)
    ));
    assert_eq!(ack.json, json!({"callId": "call-udp-e2e-1", "digit": "1"}));
    assert_eq!(ack.raw_body, r#"{"callId":"call-udp-e2e-1","digit":"1"}"#);

    let status_cb = callbacks
        .wait_for("/status", Duration::from_secs(2))
        .await
        .ok_or("no status callback")?;
    assert!(verify_gateway_signature(
        &status_cb.raw_body,
        status_cb.signature.as_deref(),
        Some(SECRET)
    ));
    assert_eq!(status_cb.json["callId"], "call-udp-e2e-1");
    assert_eq!(status_cb.json["status"], "answered");
    assert_eq!(status_cb.json["dtmfDigit"], "1");
    assert_eq!(status_cb.json["sipStatusCode"], 200);
    assert!(status_cb
        .raw_body
        .starts_with(r#"{"callId":"call-udp-e2e-1","status":"answered","statusMessage":"#));
    assert!(callbacks.find("/action/escalate").is_none());

    pbx_task.abort();
    rtp_task.abort();
    server.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn in_band_dtmf_2_is_found_in_pcmu_when_the_pbx_sends_no_rfc4733() -> TestResult {
    let callbacks = HttpRecorder::start().await?;
    let (server, url) = gateway(
        Some(SECRET),
        TtsPreference::Only(TtsBackendKind::Synthetic),
        None,
    )
    .await?;
    let pbx = udp().await?;
    let rtp = udp().await?;
    let pbx_rtp_port = port_of(&rtp)?;
    let client_rtp: Arc<Shared<Option<std::net::SocketAddr>>> = Shared::new(None);

    let rtp_task = {
        let (rtp, client_rtp) = (Arc::clone(&rtp), Arc::clone(&client_rtp));
        tokio::spawn(async move {
            let mut sent = false;
            while recv_from(&rtp, Duration::from_secs(30)).await.is_some() {
                let (false, Some(to)) = (sent, client_rtp.get()) else {
                    continue;
                };
                sent = true;
                let Ok(tone) = generate_dtmf_tone_pcm16("2", 100.0, 8000.0) else {
                    return;
                };
                let encoded = encode_mulaw(&tone);
                for frame in 0..5_u16 {
                    let start = usize::from(frame) * 160;
                    let packet = encode_rtp_packet(
                        0,
                        frame == 0,
                        frame + 1,
                        u32::from(frame + 1) * 160,
                        0x1122_3344,
                        &encoded[start..start + 160],
                    );
                    let _ = rtp.send_to(&packet, to).await;
                }
            }
        })
    };
    let pbx_task = {
        let (pbx, client_rtp) = (Arc::clone(&pbx), Arc::clone(&client_rtp));
        tokio::spawn(async move {
            while let Some((buf, from)) = recv_from(&pbx, Duration::from_secs(30)).await {
                let Ok(msg) = parse_sip_message(&buf) else {
                    continue;
                };
                let to = msg.header("to").unwrap_or_default().to_string();
                match msg.method.as_deref() {
                    Some("INVITE") => {
                        if let Ok(offer) = parse_sdp_answer(&msg.body) {
                            client_rtp.set(
                                format!("{}:{}", offer.remote_ip, offer.remote_rtp_port)
                                    .parse()
                                    .ok(),
                            );
                        }
                        let sdp = format!(
                            "v=0\r\no=legacy 1 1 IN IP4 127.0.0.1\r\ns=LegacyPBX\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\nm=audio {pbx_rtp_port} RTP/AVP 0\r\na=rtpmap:0 PCMU/8000\r\n"
                        );
                        let _ = pbx
                            .send_to(
                                &reply(
                                    &msg,
                                    200,
                                    "OK",
                                    &format!("{to};tag=legacy1"),
                                    &[("Content-Type", "application/sdp")],
                                    Some(&sdp),
                                ),
                                from,
                            )
                            .await;
                    }
                    Some("BYE") => {
                        let _ = pbx
                            .send_to(&reply(&msg, 200, "OK", &to, &[], None), from)
                            .await;
                    }
                    _ => {}
                }
            }
        })
    };

    let (status, answer) = post_json(
        &format!("{url}/call"),
        &json!({
            "callId": "call-inband-2",
            "to": "4002",
            "message": "Alert! Press 2 to escalate.",
            "sync": true,
            "frameIntervalMs": 5,
            "dtmfTimeoutMs": 1500,
            "actions": {"2": format!("{}/action/escalate", callbacks.base_url)},
            "sip": {"pbxHost": "127.0.0.1", "pbxPort": port_of(&pbx)?, "transport": "udp"},
        }),
        Some(SECRET),
    )
    .await?;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["outcome"], "answered");
    assert_eq!(answer["dtmfDigit"], "2");
    let escalate = callbacks
        .wait_for("/action/escalate", Duration::from_secs(2))
        .await
        .ok_or("no escalate callback")?;
    assert_eq!(
        escalate.json,
        json!({"callId": "call-inband-2", "digit": "2"})
    );

    pbx_task.abort();
    rtp_task.abort();
    server.stop().await;
    Ok(())
}

/// Two people are called at once, and there is one port for the audio.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_call_waits_for_an_audio_port_that_another_call_has() -> TestResult {
    let callbacks = HttpRecorder::start().await?;
    let (server, url) = gateway(
        Some(SECRET),
        TtsPreference::Only(TtsBackendKind::Synthetic),
        None,
    )
    .await?;
    let pbx = udp().await?;
    let pbx_port = port_of(&pbx)?;
    let rang: Arc<Shared<Vec<(String, u64)>>> = Shared::new(Vec::new());
    let pbx_task = {
        let rang = Arc::clone(&rang);
        tokio::spawn(async move {
            while let Some((packet, from)) = recv_from(&pbx, Duration::from_secs(30)).await {
                let Ok(msg) = parse_sip_message(&packet) else {
                    continue;
                };
                if msg.method.as_deref() != Some("INVITE") {
                    continue;
                }
                let call = msg.header("call-id").unwrap_or_default().to_string();
                if let Ok(offer) = parse_sdp_answer(&msg.body) {
                    rang.update(|calls| calls.push((call, offer.remote_rtp_port)));
                }
                // The PBX has the call, which need not be sent again.
                let to = msg.header("to").unwrap_or_default();
                let _ = pbx
                    .send_to(&reply(&msg, 100, "Trying", to, &[], None), from)
                    .await;
                let pbx = Arc::clone(&pbx);
                tokio::spawn(async move {
                    // The phone rings for a while.
                    tokio::time::sleep(Duration::from_millis(700)).await;
                    let to = format!("{};tag=busy1", msg.header("to").unwrap_or_default());
                    let busy = reply(&msg, 486, "Busy Here", &to, &[], None);
                    let _ = pbx.send_to(&busy, from).await;
                });
            }
        })
    };
    let port = loop {
        let free = udp().await?;
        let port = port_of(&free)?;
        if port % 2 == 0 {
            break port;
        }
    };
    let calls = ["call-first", "call-second"];
    for call in calls {
        let (status, answer) = post_json(
            &format!("{url}/call"),
            &json!({
                "callId": call,
                "to": "5001",
                "message": "Checkout is down",
                "statusCallbackUrl": format!("{}/{call}", callbacks.base_url),
                "sip": {
                    "pbxHost": "127.0.0.1", "pbxPort": pbx_port, "transport": "udp",
                    "rtpPortMin": port, "rtpPortMax": port,
                },
            }),
            Some(SECRET),
        )
        .await?;
        assert_eq!(status, 202, "{answer}");
    }
    for call in calls {
        let ended = callbacks
            .wait_for(&format!("/{call}"), Duration::from_secs(20))
            .await
            .ok_or_else(|| format!("{call} did not end"))?;
        assert_eq!(ended.json["status"], "busy", "{}", ended.raw_body);
    }
    let mut rang = rang.get();
    rang.sort();
    let port = u64::from(port);
    assert_eq!(rang, calls.map(|call| (call.to_string(), port)));

    pbx_task.abort();
    server.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sip_over_tcp_answers_options_and_an_async_call_reports_486_busy() -> TestResult {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let callbacks = HttpRecorder::start().await?;
    let (server, url) = gateway(
        Some(SECRET),
        TtsPreference::Only(TtsBackendKind::Synthetic),
        None,
    )
    .await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let tcp_port = listener.local_addr()?.port();
    let pbx_task = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0_u8; 4096];
                loop {
                    let Ok(len) = stream.read(&mut chunk).await else {
                        return;
                    };
                    if len == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..len]);
                    let (messages, remainder) = extract_sip_stream_messages(&buf);
                    buf = remainder;
                    for msg in messages {
                        let to = msg.header("to").unwrap_or_default().to_string();
                        let answer = match msg.method.as_deref() {
                            Some("OPTIONS") => {
                                reply(&msg, 200, "OK", &format!("{to};tag=opt1"), &[], None)
                            }
                            Some("INVITE") => reply(
                                &msg,
                                486,
                                "Busy Here",
                                &format!("{to};tag=busy1"),
                                &[],
                                None,
                            ),
                            _ => continue,
                        };
                        let _ = stream.write_all(&answer).await;
                    }
                }
            });
        }
    });

    let sip = json!({"pbxHost": "127.0.0.1", "pbxPort": tcp_port, "transport": "tcp"});
    let (status, answer) =
        post_json(&format!("{url}/test"), &json!({"sip": sip}), Some(SECRET)).await?;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["ok"], true);
    assert_eq!(answer["statusCode"], 200);
    assert_eq!(answer["message"], "SIP OPTIONS 200 OK");
    assert_eq!(answer["sipRegistration"]["state"], "disabled");

    let (status, answer) = post_json(
        &format!("{url}/call"),
        &json!({
            "callId": "call-tcp-busy-1",
            "to": "5001",
            "message": "Async busy test",
            "statusCallbackUrl": format!("{}/status-busy", callbacks.base_url),
            "sip": sip,
        }),
        Some(SECRET),
    )
    .await?;
    assert_eq!(status, 202);
    assert_eq!(
        answer,
        json!({"ok": true, "callId": "call-tcp-busy-1", "status": "calling"})
    );

    let busy = callbacks
        .wait_for("/status-busy", Duration::from_secs(3))
        .await
        .ok_or("no busy callback")?;
    assert!(verify_gateway_signature(
        &busy.raw_body,
        busy.signature.as_deref(),
        Some(SECRET)
    ));
    assert_eq!(
        busy.json,
        json!({
            "callId": "call-tcp-busy-1",
            "status": "busy",
            "statusMessage": "SIP 486 Busy Here",
            "sipStatusCode": 486,
            "dtmfDigit": null,
            "durationSeconds": 0,
        })
    );

    pbx_task.abort();
    server.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_phone_nobody_picks_up_is_a_no_answer_a_silent_pbx_a_failure_and_an_unreachable_one_a_500(
) -> TestResult {
    let (server, url) = gateway(
        Some("test-gw-secret"),
        TtsPreference::Only(TtsBackendKind::Synthetic),
        None,
    )
    .await?;
    let ringing = TelephoneSystem::over_udp(Phone::Rings).await?;
    let ringing_port = ringing.endpoint().pbx_port;
    let silent = udp().await?;
    let silent_port = port_of(&silent)?;
    for (port, outcome, why) in [
        (
            ringing_port,
            "no-answer",
            "SIP INVITE ring timeout.".to_string(),
        ),
        (
            f64::from(silent_port),
            "failed",
            format!(
                "The telephone system at 127.0.0.1:{silent_port} did not answer for 1 seconds."
            ),
        ),
    ] {
        let (status, answer) = post_json(
            &format!("{url}/call"),
            &json!({
                "to": "100",
                "message": "Hello",
                "sync": true,
                "ringTimeoutMs": 1000,
                "sip": {"pbxHost": "127.0.0.1", "pbxPort": port},
            }),
            Some("test-gw-secret"),
        )
        .await?;
        assert_eq!(status, 200);
        assert_eq!(answer["ok"], false);
        assert_eq!(answer["outcome"], outcome);
        assert_eq!(answer["sipStatusCode"], 408);
        assert_eq!(answer["statusMessage"], why);
        assert!(answer["callId"].as_str().unwrap_or_default().len() >= 36);
    }

    // Nothing listens: the connection is refused before the call starts, as
    // Node let the error answer the request.
    let closed = std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port();
    let (status, answer) = post_json(
        &format!("{url}/call"),
        &json!({
            "to": "100",
            "message": "Hello",
            "sync": true,
            "sip": {"pbxHost": "127.0.0.1", "pbxPort": closed, "transport": "tcp"},
        }),
        Some("test-gw-secret"),
    )
    .await?;
    assert_eq!(status, 500);
    assert_eq!(
        answer["error"],
        format!("connect ECONNREFUSED 127.0.0.1:{closed}")
    );

    let (status, answer) = post_json(
        &format!("{url}/test"),
        &json!({"sip": {"pbxHost": "127.0.0.1", "pbxPort": closed, "transport": "tcp"}}),
        Some("test-gw-secret"),
    )
    .await?;
    assert_eq!(status, 500);
    assert_eq!(
        answer["error"],
        format!("connect ECONNREFUSED 127.0.0.1:{closed}")
    );
    server.stop().await;

    // A gateway started without GATEWAY_SECRET MUST fail closed with 503.
    let (unconfigured, unconfigured_url) =
        gateway(None, TtsPreference::Only(TtsBackendKind::Synthetic), None).await?;
    let (status, _) = post_json(&format!("{unconfigured_url}/test"), &json!({}), None).await?;
    assert_eq!(status, 503);
    unconfigured.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pbx_that_hangs_up_ends_the_call_and_a_pbx_without_credentials_fails_its_challenge(
) -> TestResult {
    let (server, url) = gateway(
        Some("test-gw-secret"),
        TtsPreference::Only(TtsBackendKind::Synthetic),
        None,
    )
    .await?;
    let pbx = udp().await?;
    let rtp = udp().await?;
    let pbx_rtp_port = port_of(&rtp)?;
    let bye_answered = Arc::new(AtomicU16::new(0));
    let pbx_task = {
        let (pbx, bye_answered) = (Arc::clone(&pbx), Arc::clone(&bye_answered));
        tokio::spawn(async move {
            while let Some((buf, from)) = recv_from(&pbx, Duration::from_secs(30)).await {
                let Ok(msg) = parse_sip_message(&buf) else {
                    continue;
                };
                let to = msg.header("to").unwrap_or_default().to_string();
                if msg.is_response {
                    if msg.header("cseq").is_some_and(|cseq| cseq.ends_with("BYE")) {
                        bye_answered.store(msg.code(), Ordering::SeqCst);
                    }
                    continue;
                }
                if msg.method.as_deref() != Some("INVITE") {
                    continue;
                }
                if msg.header("to").unwrap_or_default().contains("+1999") {
                    let _ = pbx
                        .send_to(
                            &reply(
                                &msg,
                                407,
                                "Proxy Authentication Required",
                                &format!("{to};tag=p"),
                                &[("Proxy-Authenticate", "Digest realm=\"r\", nonce=\"n\"")],
                                None,
                            ),
                            from,
                        )
                        .await;
                    continue;
                }
                let sdp =
                    format!("v=0\r\nc=IN IP4 127.0.0.1\r\nm=audio {pbx_rtp_port} RTP/AVP 8\r\n");
                let tagged = format!("{to};tag=hangs-up");
                let _ = pbx
                    .send_to(
                        &reply(
                            &msg,
                            200,
                            "OK",
                            &tagged,
                            &[("Content-Type", "application/sdp")],
                            Some(&sdp),
                        ),
                        from,
                    )
                    .await;
                // The callee hangs up while the alert is spoken.
                tokio::time::sleep(Duration::from_millis(60)).await;
                let bye = ou_sip_gateway::sip_message::serialize_sip_request(
                    "BYE",
                    "sip:oneuptime@127.0.0.1",
                    &[
                        ("Via", "SIP/2.0/UDP 127.0.0.1:1;branch=z9hG4bKbye"),
                        ("From", &tagged),
                        ("To", msg.header("from").unwrap_or_default()),
                        ("Call-ID", msg.header("call-id").unwrap_or_default()),
                        ("CSeq", "9 BYE"),
                    ],
                    None,
                );
                let _ = pbx.send_to(&bye, from).await;
            }
        })
    };

    let started = tokio::time::Instant::now();
    let (status, answer) = post_json(
        &format!("{url}/call"),
        &json!({
            "to": "+1555",
            "message": "A long alert that is never heard to its end. ".repeat(20),
            "sync": true,
            "repeatCount": 3,
            "dtmfTimeoutMs": 5000,
            "sip": {"pbxHost": "127.0.0.1", "pbxPort": port_of(&pbx)?},
        }),
        Some("test-gw-secret"),
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(answer["outcome"], "answered");
    assert_eq!(
        answer["statusMessage"],
        "Call answered and alert message spoken."
    );
    assert!(answer.get("dtmfDigit").is_none(), "{answer}");
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "the hang-up did not end the call"
    );
    assert!(
        eventually(Duration::from_secs(1), || bye_answered
            .load(Ordering::SeqCst)
            == 200)
        .await
    );

    let (status, answer) = post_json(
        &format!("{url}/call"),
        &json!({
            "to": "+1999",
            "message": "Hello",
            "sync": true,
            "sip": {"pbxHost": "127.0.0.1", "pbxPort": port_of(&pbx)?},
        }),
        Some("test-gw-secret"),
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(answer["outcome"], "failed");
    assert_eq!(answer["sipStatusCode"], 407);
    assert_eq!(
        answer["statusMessage"],
        "SIP authentication failed (HTTP/SIP 407)."
    );

    pbx_task.abort();
    server.stop().await;
    Ok(())
}

/// A call placed after its 202 whose transport to the PBX cannot be opened -
/// a TCP PBX that refuses, a TLS PBX whose certificate is not trusted, a host
/// that does not resolve - is reported failed to its status callback, signed,
/// with why (a certificate's in OpenSSL's words), so the app's call is not
/// left calling.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_async_call_whose_pbx_cannot_be_reached_reports_failed_to_its_callback() -> TestResult {
    let callbacks = HttpRecorder::start().await?;
    let (server, url) = gateway(
        Some(SECRET),
        TtsPreference::Only(TtsBackendKind::Synthetic),
        None,
    )
    .await?;

    // Nothing listens there.
    let closed = std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port();

    // A TLS PBX whose certificate a CA the gateway does not trust signed.
    let ca = ou_http_kit::testing::TestCa::new("Untrusted PBX CA")?;
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(ca.server_config(&["127.0.0.1"])?));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let tls_port = listener.local_addr()?.port();
    let tls_pbx = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let _ = acceptor.accept(stream).await;
            });
        }
    });

    for (call_id, sip, why) in [
        (
            "call-refused-1",
            json!({"pbxHost": "127.0.0.1", "pbxPort": closed, "transport": "tcp"}),
            format!("connect ECONNREFUSED 127.0.0.1:{closed}"),
        ),
        (
            "call-untrusted-1",
            json!({"pbxHost": "127.0.0.1", "pbxPort": tls_port, "transport": "tls"}),
            "unable to verify the first certificate".to_string(),
        ),
        (
            "call-unresolvable-1",
            json!({"pbxHost": "pbx.invalid", "pbxPort": 5061, "transport": "tcp"}),
            "getaddrinfo ENOTFOUND pbx.invalid".to_string(),
        ),
    ] {
        let path = format!("/status-{call_id}");
        let (status, answer) = post_json(
            &format!("{url}/call"),
            &json!({
                "callId": call_id,
                "to": "5001",
                "message": "The PBX cannot be reached",
                "statusCallbackUrl": format!("{}{path}", callbacks.base_url),
                "sip": sip,
            }),
            Some(SECRET),
        )
        .await?;
        assert_eq!(status, 202, "{call_id}: {answer}");
        assert_eq!(
            answer,
            json!({"ok": true, "callId": call_id, "status": "calling"})
        );

        let reported = callbacks
            .wait_for(&path, Duration::from_secs(15))
            .await
            .ok_or_else(|| format!("{call_id}: no status callback"))?;
        assert!(
            verify_gateway_signature(
                &reported.raw_body,
                reported.signature.as_deref(),
                Some(SECRET)
            ),
            "{call_id}: the callback is not signed"
        );
        assert_eq!(
            reported.json,
            json!({
                "callId": call_id,
                "status": "failed",
                "statusMessage": why,
                "sipStatusCode": 0,
                "dtmfDigit": null,
                "durationSeconds": 0,
            }),
            "{call_id}"
        );
    }

    tls_pbx.abort();
    server.stop().await;
    Ok(())
}
