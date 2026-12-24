//! The Rust gateway gives what the Node.js gateway gave, byte for byte, for
//! the same input. `fixtures/node_gateway_vectors.json` holds what
//! `packages/SipVoiceGateway/src` (as of 2fae7894402, compiled with its own
//! tsconfig and run with Node.js 26) returned for: every sample through
//! G.711 and every byte back, its tones, WAV files it read, DTMF it found
//! (in tones as they are, through G.711, and with noise), SIP messages and
//! streams it parsed and wrote, Digest challenges and answers, SRTP keys,
//! packets and replay decisions, SDP offers and answers, RTP packets and SIP
//! users.

use serde_json::Value;
use sha2::{Digest, Sha256};

use ou_sip_gateway::digest::{
    build_sip_digest_authorization, parse_sip_digest_challenge, DigestAnswerInput,
};
use ou_sip_gateway::g711::{
    alaw_to_linear, decode_alaw, decode_mulaw, encode_alaw, encode_mulaw, generate_dtmf_tone_pcm16,
    generate_sine_tone_pcm16, linear_to_alaw, linear_to_mulaw, mulaw_to_linear,
    parse_wav_to_pcm16_mono8k,
};
use ou_sip_gateway::goertzel::{detect_dtmf_from_pcm16, GoertzelDtmfStream};
use ou_sip_gateway::inbound::extract_sip_user;
use ou_sip_gateway::rtp::{encode_rfc4733_event_packet, encode_rtp_packet, Rfc4733Event};
use ou_sip_gateway::sdp::{
    build_sdp_offer, parse_sdp_answer, parse_sdp_crypto_line, SdpCryptoAttribute, SdpOfferInput,
};
use ou_sip_gateway::sip_message::{
    extract_sip_stream_messages, extract_tag_from_header, parse_cseq_header, parse_sip_message,
    serialize_sip_request, serialize_sip_response, SipMessage,
};
use ou_sip_gateway::srtp::{
    aes_cm_crypt, build_aes_cm_iv, derive_srtp_key, scrub_sdp_crypto_keys, SipSrtpMode,
    SrtpContext, SrtpCryptoSuite,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn vectors() -> Result<Value, Box<dyn std::error::Error>> {
    Ok(serde_json::from_str(include_str!(
        "../fixtures/node_gateway_vectors.json"
    ))?)
}

fn sha256_of_samples(samples: &[i16]) -> String {
    let mut hasher = Sha256::new();
    for sample in samples {
        hasher.update(sample.to_le_bytes());
    }
    hex::encode(hasher.finalize())
}

fn str_of<'a>(value: &'a Value, key: &str) -> Result<&'a str, Box<dyn std::error::Error>> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{key} is not a string in {value}").into())
}

fn f64_of(value: &Value, key: &str) -> Result<f64, Box<dyn std::error::Error>> {
    value
        .get(key)
        .and_then(Value::as_f64)
        .ok_or_else(|| format!("{key} is not a number in {value}").into())
}

fn array_of<'a>(value: &'a Value, key: &str) -> Result<&'a Vec<Value>, Box<dyn std::error::Error>> {
    value
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("{key} is not an array in {value}").into())
}

fn samples_of(value: &Value, key: &str) -> Result<Vec<i64>, Box<dyn std::error::Error>> {
    Ok(array_of(value, key)?
        .iter()
        .filter_map(Value::as_i64)
        .collect())
}

fn to_i64(samples: &[i16]) -> Vec<i64> {
    samples.iter().map(|s| i64::from(*s)).collect()
}

#[test]
fn g711_encodes_and_decodes_every_value_as_node_did() -> TestResult {
    let v = vectors()?;
    let g711 = &v["g711"];
    let mut mulaw = Vec::with_capacity(65_536);
    let mut alaw = Vec::with_capacity(65_536);
    for sample in -32_768..=32_767 {
        mulaw.push(linear_to_mulaw(sample));
        alaw.push(linear_to_alaw(sample));
    }
    assert_eq!(
        hex::encode(Sha256::digest(&mulaw)),
        str_of(g711, "mulawEncodeSha256")?
    );
    assert_eq!(
        hex::encode(Sha256::digest(&alaw)),
        str_of(g711, "alawEncodeSha256")?
    );
    let mulaw_decode: Vec<i64> = (0..=255_u8)
        .map(|b| i64::from(mulaw_to_linear(b)))
        .collect();
    let alaw_decode: Vec<i64> = (0..=255_u8).map(|b| i64::from(alaw_to_linear(b))).collect();
    assert_eq!(mulaw_decode, samples_of(g711, "mulawDecode")?);
    assert_eq!(alaw_decode, samples_of(g711, "alawDecode")?);
    Ok(())
}

#[test]
fn tones_are_the_samples_node_made() -> TestResult {
    let v = vectors()?;
    for tone in array_of(&v, "tones")? {
        let pcm = if str_of(tone, "kind")? == "sine" {
            generate_sine_tone_pcm16(
                f64_of(tone, "ms")?,
                f64_of(tone, "f")?,
                f64_of(tone, "rate")?,
                f64_of(tone, "amp")?,
            )
        } else {
            generate_dtmf_tone_pcm16(str_of(tone, "digit")?, f64_of(tone, "ms")?, 8000.0)?
        };
        assert_eq!(pcm.len() as f64, f64_of(tone, "length")?, "{tone}");
        assert_eq!(
            to_i64(&pcm[..pcm.len().min(12)]),
            samples_of(tone, "head")?,
            "{tone}"
        );
        assert_eq!(sha256_of_samples(&pcm), str_of(tone, "sha256")?, "{tone}");
    }
    assert!(generate_dtmf_tone_pcm16("x", 20.0, 8000.0).is_err());
    assert!(generate_dtmf_tone_pcm16("12", 20.0, 8000.0).is_err());
    Ok(())
}

#[test]
fn wav_files_read_to_the_samples_node_read() -> TestResult {
    let v = vectors()?;
    for wav in array_of(&v, "wavs")? {
        let bytes = hex::decode(str_of(wav, "wavHex")?)?;
        let pcm = parse_wav_to_pcm16_mono8k(&bytes)?;
        let name = str_of(wav, "name")?;
        assert_eq!(pcm.len() as f64, f64_of(wav, "length")?, "{name}");
        assert_eq!(
            to_i64(&pcm[..pcm.len().min(16)]),
            samples_of(wav, "head")?,
            "{name}"
        );
        assert_eq!(sha256_of_samples(&pcm), str_of(wav, "sha256")?, "{name}");
    }
    assert!(parse_wav_to_pcm16_mono8k(b"not-a-wav").is_err());
    Ok(())
}

/// The noise the vectors were made with: a 32-bit linear congruential generator.
fn noisy(raw: &[i16], seed: u32, amount: f64) -> Vec<i16> {
    let mut x = seed;
    raw.iter()
        .map(|sample| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let r = f64::from(x) / 4_294_967_296.0;
            let value = f64::from(*sample) + ou_sip_gateway::js::round((r * 2.0 - 1.0) * amount);
            value.clamp(-32_768.0, 32_767.0) as i16
        })
        .collect()
}

#[test]
fn dtmf_is_found_where_node_found_it() -> TestResult {
    let v = vectors()?;
    let goertzel = &v["goertzel"];
    for case in array_of(goertzel, "cases")? {
        let digit = str_of(case, "digit")?;
        let ms = f64_of(case, "ms")?;
        let raw = generate_dtmf_tone_pcm16(digit, ms, 8000.0)?;
        let noise = f64_of(case, "noise")?;
        let pcm = match str_of(case, "via")? {
            "mulaw" => decode_mulaw(&encode_mulaw(&raw)),
            "alaw" => decode_alaw(&encode_alaw(&raw)),
            _ if noise > 0.0 => {
                let first = u32::from(digit.as_bytes()[0]);
                // `d.charCodeAt(0) * 31 + ms + noise`: small whole numbers.
                let seed = first * 31 + ms as u32 + noise as u32;
                noisy(&raw, seed, noise)
            }
            _ => raw,
        };
        let found = detect_dtmf_from_pcm16(&pcm, 8000.0).map(String::from);
        assert_eq!(found.as_deref(), case["found"].as_str(), "{case}");
    }

    let sequence = array_of(goertzel, "streamSequence")?;
    let expected = array_of(goertzel, "streamOut")?;
    let mut two = GoertzelDtmfStream::new(2);
    let mut three = GoertzelDtmfStream::new(3);
    for (step, want) in sequence.iter().zip(expected) {
        let key = step.as_str().unwrap_or("-");
        let frame = if key == "-" {
            vec![0_i16; 160]
        } else {
            generate_dtmf_tone_pcm16(key, 20.0, 8000.0)?
        };
        let got = [
            two.push_frame(&frame, 8000.0).map(String::from),
            three.push_frame(&frame, 8000.0).map(String::from),
        ];
        assert_eq!(got[0].as_deref(), want[0].as_str(), "{step} {want}");
        assert_eq!(got[1].as_deref(), want[1].as_str(), "{step} {want}");
    }

    assert!(goertzel["silence"].is_null());
    assert_eq!(detect_dtmf_from_pcm16(&[0; 160], 8000.0), None);
    let short = generate_dtmf_tone_pcm16("5", 9.0, 8000.0)?;
    assert_eq!(
        detect_dtmf_from_pcm16(&short, 8000.0)
            .map(String::from)
            .as_deref(),
        goertzel["short"].as_str()
    );
    let single = generate_sine_tone_pcm16(60.0, 697.0, 8000.0, 16_000.0);
    assert_eq!(
        detect_dtmf_from_pcm16(&single, 8000.0)
            .map(String::from)
            .as_deref(),
        goertzel["single"].as_str()
    );
    Ok(())
}

/// A parsed message as Node's JSON wrote it.
fn message_json(message: &SipMessage) -> Value {
    let mut out = serde_json::Map::new();
    out.insert("isResponse".into(), Value::Bool(message.is_response));
    if let Some(code) = message.status_code {
        out.insert("statusCode".into(), Value::from(code));
    }
    if let Some(reason) = &message.reason_phrase {
        out.insert("reasonPhrase".into(), Value::from(reason.clone()));
    }
    if let Some(method) = &message.method {
        out.insert("method".into(), Value::from(method.clone()));
    }
    if let Some(uri) = &message.request_uri {
        out.insert("requestUri".into(), Value::from(uri.clone()));
    }
    let headers: serde_json::Map<String, Value> = message
        .headers
        .iter()
        .map(|(name, values)| (name.clone(), Value::from(values.clone())))
        .collect();
    out.insert("headers".into(), Value::Object(headers));
    out.insert("body".into(), Value::from(message.body.clone()));
    Value::Object(out)
}

#[test]
fn sip_messages_parse_and_frame_as_node_did() -> TestResult {
    let v = vectors()?;
    for case in array_of(&v, "messages")? {
        let raw = str_of(case, "raw")?;
        match parse_sip_message(raw.as_bytes()) {
            Ok(message) => assert_eq!(message_json(&message), case["ok"], "{raw:?}"),
            Err(error) => assert_eq!(
                Some(error.to_string().as_str()),
                case["error"].as_str(),
                "{raw:?}"
            ),
        }
    }
    for case in array_of(&v, "badStartLines")? {
        let line = str_of(case, "line")?;
        let error = parse_sip_message(format!("{line}\r\n\r\n").as_bytes())
            .err()
            .map(|error| error.to_string());
        assert_eq!(error.as_deref(), case["error"].as_str(), "{line:?}");
    }

    let serialized = [
        serialize_sip_response(
            180,
            "Ringing",
            &[("v", "SIP/2.0/TCP 1"), ("i", "c1"), ("CSeq", "1 INVITE")],
            None,
        ),
        serialize_sip_request(
            "BYE",
            "sip:a@b",
            &[("Call-ID", "c1"), ("l", "3")],
            Some("xyz"),
        ),
        serialize_sip_request("INFO", "sip:a@b", &[("content-LENGTH", "2")], Some("hé")),
    ];
    let expected: Vec<&str> = array_of(&v, "serialized")?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let got: Vec<String> = serialized.iter().map(hex::encode).collect();
    assert_eq!(got, expected);

    let stream = hex::decode(str_of(&v, "streamHex")?)?;
    for case in array_of(&v, "streams")? {
        let cut = f64_of(case, "cut")? as usize;
        let (messages, remainder) = extract_sip_stream_messages(&stream[..cut]);
        let statuses: Vec<Value> = messages
            .iter()
            .map(|m| match (&m.status_code, &m.method) {
                (Some(code), _) => Value::from(*code),
                (None, Some(method)) => Value::from(method.clone()),
                _ => Value::Null,
            })
            .collect();
        assert_eq!(Value::Array(statuses), case["statuses"], "cut {cut}");
        assert_eq!(
            hex::encode(remainder),
            str_of(case, "remainderHex")?,
            "cut {cut}"
        );
    }

    for pair in array_of(&v, "tags")? {
        let header = pair[0].as_str().unwrap_or_default();
        assert_eq!(
            extract_tag_from_header(Some(header)),
            pair[1].as_str().unwrap_or_default(),
            "{header:?}"
        );
    }
    for pair in array_of(&v, "cseqs")? {
        let header = pair[0].as_str().unwrap_or_default();
        let got = parse_cseq_header(Some(header));
        match pair[1].as_object() {
            None => assert_eq!(got, None, "{header:?}"),
            Some(want) => {
                let (seq, method) = got.ok_or("no CSeq")?;
                assert_eq!(Some(method.as_str()), want["method"].as_str());
                // Node read the digits as a double; this reads them as a u64,
                // saturating, which no sequence number of the gateway's reaches.
                assert_eq!(
                    seq as f64,
                    want["seq"]
                        .as_f64()
                        .unwrap_or_default()
                        .min(u64::MAX as f64)
                );
            }
        }
    }
    Ok(())
}

#[test]
fn digest_challenges_and_answers_are_nodes() -> TestResult {
    let v = vectors()?;
    for case in array_of(&v, "digest")? {
        let header = str_of(case, "header")?;
        match parse_sip_digest_challenge(header) {
            Err(error) => assert_eq!(
                Some(error.to_string().as_str()),
                case["error"].as_str(),
                "{header}"
            ),
            Ok(challenge) => {
                let parsed = &case["parsed"];
                assert_eq!(
                    Some(challenge.realm.as_str()),
                    parsed["realm"].as_str(),
                    "{header}"
                );
                assert_eq!(
                    Some(challenge.nonce.as_str()),
                    parsed["nonce"].as_str(),
                    "{header}"
                );
                assert_eq!(challenge.qop.as_deref(), parsed["qop"].as_str(), "{header}");
                assert_eq!(
                    challenge.opaque.as_deref(),
                    parsed["opaque"].as_str(),
                    "{header}"
                );
                assert_eq!(
                    Some(challenge.algorithm.as_str()),
                    parsed["algorithm"].as_str(),
                    "{header}"
                );
                let auth = build_sip_digest_authorization(&DigestAnswerInput {
                    challenge: &challenge,
                    username: "1001",
                    password: "s3cr\u{e9}t",
                    method: "invite",
                    uri: "sip:+1555@pbx",
                    nc: Some("00000002"),
                    cnonce: Some("c0ffee"),
                });
                assert_eq!(Some(auth.as_str()), case["auth"].as_str(), "{header}");
            }
        }
    }
    Ok(())
}

fn suite(name: &str) -> Result<SrtpCryptoSuite, Box<dyn std::error::Error>> {
    SrtpCryptoSuite::parse(name).ok_or_else(|| format!("unknown suite {name}").into())
}

#[test]
fn srtp_keys_packets_and_replay_decisions_are_nodes() -> TestResult {
    let v = vectors()?;
    let srtp = &v["srtp"];
    let key = hex::decode("E1F97A0D3E018BE0D64FA32C06DE4139")?;
    let salt = hex::decode("0EC675AD498AFEEBB6960B3AABE6")?;

    for case in array_of(srtp, "kdf")? {
        let r: u64 = str_of(case, "r")?.parse()?;
        let label = u8::try_from(case["label"].as_u64().unwrap_or_default())?;
        let derived = derive_srtp_key(&key, &salt, label, f64_of(case, "len")? as usize, r)?;
        assert_eq!(hex::encode(derived), str_of(case, "hex")?, "{case}");
    }
    let iv = build_aes_cm_iv(
        &hex::decode("F0F1F2F3F4F5F6F7F8F9FAFBFCFD")?,
        0xdead_beef,
        0x0102_0304,
        0xabcd,
    );
    assert_eq!(hex::encode(iv), str_of(srtp, "iv")?);
    let session_key: [u8; 16] = hex::decode("2B7E151628AED2A6ABF7158809CF4F3C")?
        .try_into()
        .map_err(|_| "key")?;
    let keystream = aes_cm_crypt(
        &session_key,
        &hex::decode("F0F1F2F3F4F5F6F7F8F9FAFBFCFD")?,
        0x1122_3344,
        7,
        0xfffe,
        &[0x5a; 70],
    );
    assert_eq!(hex::encode(keystream), str_of(srtp, "aescm")?);

    let mut senders: std::collections::HashMap<String, SrtpContext> =
        std::collections::HashMap::new();
    for case in array_of(srtp, "packets")? {
        let name = str_of(case, "suite")?.to_string();
        let rtp = hex::decode(str_of(case, "rtpHex")?)?;
        // The extension case is protected by a context of its own, as Node's was.
        let is_extension = rtp[0] & 0x10 != 0;
        let protected = if is_extension {
            SrtpContext::new(suite(&name)?, &key, &salt, None)?.protect(&rtp)?
        } else {
            let tx = match senders.entry(name.clone()) {
                std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::hash_map::Entry::Vacant(entry) => {
                    entry.insert(SrtpContext::new(suite(&name)?, &key, &salt, None)?)
                }
            };
            let protected = tx.protect(&rtp)?;
            assert_eq!(f64::from(tx.roc()), f64_of(case, "rocAfter")?, "{case}");
            protected
        };
        assert_eq!(hex::encode(protected), str_of(case, "srtpHex")?, "{case}");
    }

    for case in array_of(srtp, "unprotect")? {
        let mut rx = SrtpContext::new(suite(str_of(case, "suite")?)?, &key, &salt, None)?;
        let packets = array_of(case, "srtpHex")?;
        let accepted = array_of(case, "accepted")?;
        for (packet, want) in packets.iter().zip(accepted) {
            let bytes = hex::decode(packet.as_str().unwrap_or_default())?;
            assert_eq!(Value::Bool(rx.unprotect(&bytes).is_some()), *want, "{case}");
        }
        assert_eq!(f64::from(rx.roc()), f64_of(case, "rocAfter")?, "{case}");
    }

    for pair in array_of(&v, "scrub")? {
        let text = pair[0].as_str().unwrap_or_default();
        assert_eq!(
            scrub_sdp_crypto_keys(text),
            pair[1].as_str().unwrap_or_default(),
            "{text:?}"
        );
    }
    Ok(())
}

fn crypto_json(attr: &SdpCryptoAttribute) -> Value {
    serde_json::json!({
        "tag": attr.tag,
        "suite": attr.suite.as_str(),
        "masterKey": hex::encode(attr.master_key),
        "masterSalt": hex::encode(attr.master_salt),
        "inlineKeyMaterial": attr.inline_key_material,
    })
}

#[test]
fn sdp_offers_and_answers_are_nodes() -> TestResult {
    let v = vectors()?;
    for case in array_of(&v, "sdpAnswers")? {
        let sdp = str_of(case, "sdp")?;
        match parse_sdp_answer(sdp) {
            Err(error) => assert_eq!(
                Some(error.to_string().as_str()),
                case["error"].as_str(),
                "{sdp}"
            ),
            Ok(parsed) => {
                let want = &case["parsed"];
                assert_eq!(
                    Some(parsed.remote_ip.as_str()),
                    want["remoteIp"].as_str(),
                    "{sdp}"
                );
                assert_eq!(
                    Some(parsed.remote_rtp_port),
                    want["remoteRtpPort"].as_u64(),
                    "{sdp}"
                );
                assert_eq!(Some(parsed.codec.as_str()), want["codec"].as_str(), "{sdp}");
                assert_eq!(
                    Some(u64::from(parsed.codec_payload_type)),
                    want["codecPayloadType"].as_u64(),
                    "{sdp}"
                );
                assert_eq!(
                    parsed.telephone_event_payload_type,
                    want["telephoneEventPayloadType"].as_u64(),
                    "{sdp}"
                );
                assert_eq!(
                    Some(parsed.media_protocol.as_str()),
                    want["mediaProtocol"].as_str(),
                    "{sdp}"
                );
                assert_eq!(Some(parsed.is_srtp), want["isSrtp"].as_bool(), "{sdp}");
                let cryptos: Vec<Value> =
                    parsed.crypto_attributes.iter().map(crypto_json).collect();
                assert_eq!(Value::Array(cryptos), want["cryptoAttributes"], "{sdp}");
            }
        }
    }

    let fixed = SdpCryptoAttribute {
        tag: 1,
        suite: SrtpCryptoSuite::AesCm128HmacSha1_80,
        master_key: [1; 16],
        master_salt: [2; 14],
        inline_key_material: {
            use base64::Engine as _;
            let mut material = vec![1_u8; 16];
            material.extend([2_u8; 14]);
            base64::engine::general_purpose::STANDARD.encode(material)
        },
    };
    for case in array_of(&v, "sdpOffers")? {
        let input = &case["input"];
        let offer = build_sdp_offer(&SdpOfferInput {
            local_ip: str_of(input, "localIp")?.to_string(),
            local_rtp_port: u16::try_from(input["localRtpPort"].as_u64().unwrap_or_default())?,
            session_id: input["sessionId"].as_str().map(str::to_string),
            session_version: None,
            dtmf_payload_type: input["dtmfPayloadType"].as_u64().map(|pt| pt as u32),
            srtp_mode: SipSrtpMode::parse_lenient(input["srtpMode"].as_str().unwrap_or("off")),
            crypto_attributes: vec![fixed.clone()],
        });
        assert_eq!(Some(offer.as_str()), case["sdp"].as_str(), "{input}");
    }

    for pair in array_of(&v, "cryptoLines")? {
        let line = pair[0].as_str().unwrap_or_default();
        let parsed = parse_sdp_crypto_line(line).as_ref().map(crypto_json);
        assert_eq!(parsed.unwrap_or(Value::Null), pair[1], "{line}");
    }
    Ok(())
}

#[test]
fn rtp_packets_and_sip_users_are_nodes() -> TestResult {
    let v = vectors()?;
    let want: Vec<&str> = array_of(&v, "rtp")?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let got = [
        // Node masked the sequence number to 16 bits and the timestamp to 32.
        encode_rtp_packet(0, true, 0xffff, 1, 0xdead_beef, &[1, 2, 3]),
        encode_rtp_packet(229, false, 7, 160, 1, &[]),
        encode_rfc4733_event_packet(&Rfc4733Event {
            payload_type: 101,
            digit: "1",
            end_of_event: true,
            volume: None,
            duration: None,
            sequence_number: 1,
            timestamp: 1600,
            ssrc: 0xdead_beef,
        })?,
        encode_rfc4733_event_packet(&Rfc4733Event {
            payload_type: 96,
            digit: "#",
            end_of_event: false,
            volume: Some(70),
            // 70000 & 0xffff, as Node wrote it.
            duration: Some(70_000_u32 as u16),
            sequence_number: 65_535,
            timestamp: 0,
            ssrc: 2,
        })?,
        encode_rfc4733_event_packet(&Rfc4733Event {
            payload_type: 101,
            digit: "d",
            end_of_event: true,
            volume: None,
            duration: None,
            sequence_number: 9,
            timestamp: 9,
            ssrc: 9,
        })?,
    ];
    let got: Vec<String> = got.iter().map(hex::encode).collect();
    assert_eq!(got, want);

    for pair in array_of(&v, "sipUsers")? {
        let header = pair[0].as_str().unwrap_or_default();
        assert_eq!(
            extract_sip_user(header),
            pair[1].as_str().unwrap_or_default(),
            "{header:?}"
        );
    }
    Ok(())
}
