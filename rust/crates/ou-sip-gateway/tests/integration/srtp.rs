//! SRTP's tests, ported from `Tests/SrtpContext.test.ts`: the RFC 3711
//! Appendix B test vectors, HMAC-SHA1-80 and -32 with tampering and
//! replays, the rollover counter, SDES in SDP, then an outbound call that
//! speaks and takes a key over SRTP (and refuses a PBX that answers plain
//! RTP when SRTP is required), and an inbound call bridged over SRTP on both legs.
use crate::common;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;

use crate::common::{port_of, recv_from, reply, udp, HttpRecorder, Shared, TestResult};
use ou_sip_gateway::client::{CallOutcome, SipCallInput, SipClient};
use ou_sip_gateway::inbound::{SipInboundServer, SipInboundServerConfig, SipInboundTransportMode};
use ou_sip_gateway::rtp::{encode_rfc4733_event_packet, encode_rtp_packet, Rfc4733Event};
use ou_sip_gateway::sdp::{
    build_sdp_offer, format_sdp_crypto_line, generate_default_sdes_offers,
    generate_sdp_crypto_attribute, parse_sdp_answer, SdpCryptoAttribute, SdpOfferInput,
};
use ou_sip_gateway::sip_message::{parse_sip_message, serialize_sip_request, SipMessage};
use ou_sip_gateway::srtp::{
    aes_cm_crypt, derive_srtp_session_keys, scrub_sdp_crypto_keys, SipSrtpMode, SrtpContext,
    SrtpCryptoSuite,
};
use ou_sip_gateway::transport::{SipEndpointConfig, SipTransportKind};
use ou_sip_gateway::tts::{TtsBackendKind, TtsEngine, TtsEngineConfig, TtsPreference};

fn unhex(text: &str) -> Vec<u8> {
    hex::decode(text).unwrap_or_default()
}

fn synthetic() -> Arc<TtsEngine> {
    Arc::new(TtsEngine::new(TtsEngineConfig {
        engine_preference: TtsPreference::Only(TtsBackendKind::Synthetic),
        ..TtsEngineConfig::default()
    }))
}

fn context(attr: &SdpCryptoAttribute) -> Result<SrtpContext, common::TestError> {
    Ok(SrtpContext::new(
        attr.suite,
        &attr.master_key,
        &attr.master_salt,
        None,
    )?)
}

#[test]
fn the_key_derivation_matches_rfc_3711_appendix_b3() -> TestResult {
    let keys = derive_srtp_session_keys(
        &unhex("E1F97A0D3E018BE0D64FA32C06DE4139"),
        &unhex("0EC675AD498AFEEBB6960B3AABE6"),
    )?;
    assert_eq!(
        hex::encode_upper(keys.session_enc_key),
        "C61E7A93744F39EE10734AFE3FF7A087"
    );
    assert_eq!(
        hex::encode_upper(keys.session_auth_key),
        "CEBE321F6FF7716B6FD4AB49AF256A156D38BAA4"
    );
    assert_eq!(
        hex::encode_upper(keys.session_salt),
        "30CBBC08863D8C85D49DB34A9AE1"
    );
    assert!(derive_srtp_session_keys(&[0; 15], &[0; 14]).is_err());
    assert!(derive_srtp_session_keys(&[0; 16], &[0; 13]).is_err());
    Ok(())
}

#[test]
fn the_keystream_matches_rfc_3711_appendix_b2() -> TestResult {
    let key: [u8; 16] = unhex("2B7E151628AED2A6ABF7158809CF4F3C")
        .try_into()
        .map_err(|_| "key")?;
    let keystream = aes_cm_crypt(
        &key,
        &unhex("F0F1F2F3F4F5F6F7F8F9FAFBFCFD"),
        0,
        0,
        0,
        &[0; 48],
    );
    assert_eq!(
        hex::encode_upper(keystream),
        "E03EAD0935C95E80E166B16DD92B4EB4D23513162B02D0F72A43A2FE4A5F97AB41E95B3BB0A2E8DD477901E4FCA894C0"
    );
    assert!(aes_cm_crypt(&key, &[0; 14], 0, 0, 0, &[]).is_empty());
    Ok(())
}

#[test]
fn hmac_sha1_80_and_32_authenticate_and_refuse_tampering_and_replays() -> TestResult {
    let key = unhex("E1F97A0D3E018BE0D64FA32C06DE4139");
    let salt = unhex("0EC675AD498AFEEBB6960B3AABE6");
    for (suite, tag_len) in [
        (SrtpCryptoSuite::AesCm128HmacSha1_80, 10),
        (SrtpCryptoSuite::AesCm128HmacSha1_32, 4),
    ] {
        let mut tx = SrtpContext::new(suite, &key, &salt, None)?;
        let mut rx = SrtpContext::new(suite, &key, &salt, None)?;
        let payload = vec![0x55_u8; 160];
        let rtp = encode_rtp_packet(0, true, 100, 1600, 0x1234_5678, &payload);
        let srtp = tx.protect(&rtp)?;
        assert_eq!(srtp.len(), rtp.len() + tag_len);
        assert_eq!(srtp[..12], rtp[..12]);
        assert_ne!(srtp[12..12 + payload.len()], payload[..]);

        let mut tampered_payload = srtp.clone();
        tampered_payload[20] ^= 0x01;
        assert_eq!(rx.unprotect(&tampered_payload), None);
        let mut tampered_tag = srtp.clone();
        let last = tampered_tag.len() - 1;
        tampered_tag[last] ^= 0xff;
        assert_eq!(rx.unprotect(&tampered_tag), None);

        assert_eq!(rx.unprotect(&srtp).as_deref(), Some(&rtp[..]));
        assert_eq!(rx.unprotect(&srtp), None);

        let old = tx.protect(&encode_rtp_packet(
            0,
            false,
            101,
            1760,
            0x1234_5678,
            &[0xaa; 160],
        ))?;
        let ahead = tx.protect(&encode_rtp_packet(
            0,
            false,
            170,
            12_800,
            0x1234_5678,
            &[0xbb; 160],
        ))?;
        let in_window = tx.protect(&encode_rtp_packet(
            0,
            false,
            150,
            9600,
            0x1234_5678,
            &[0xcc; 160],
        ))?;
        assert!(rx.unprotect(&ahead).is_some());
        assert!(rx.unprotect(&in_window).is_some());
        assert_eq!(rx.unprotect(&in_window), None);
        // 101 is 69 behind 170: outside the 64-packet window.
        assert_eq!(rx.unprotect(&old), None);
    }
    Ok(())
}

#[test]
fn the_rollover_counter_follows_the_16_bit_sequence_wrap() -> TestResult {
    let key = unhex("00112233445566778899AABBCCDDEEFF");
    let salt = unhex("0102030405060708090A0B0C0D0E");
    let mut tx = SrtpContext::new(SrtpCryptoSuite::AesCm128HmacSha1_80, &key, &salt, None)?;
    let mut rx = SrtpContext::new(SrtpCryptoSuite::AesCm128HmacSha1_80, &key, &salt, None)?;
    for seq in [65_534_u16, 65_535, 0, 1, 2] {
        let rtp = encode_rtp_packet(
            0,
            false,
            seq,
            u32::from(seq) * 160,
            0xabcd_ef01,
            &[(seq & 0xff) as u8; 160],
        );
        let protected = tx.protect(&rtp)?;
        assert_eq!(
            rx.unprotect(&protected).as_deref(),
            Some(&rtp[..]),
            "seq {seq}"
        );
    }
    assert_eq!(tx.roc(), 1);
    assert_eq!(rx.roc(), 1);
    Ok(())
}

#[test]
fn sdes_attributes_round_trip_and_keys_are_scrubbed() -> TestResult {
    let offers = generate_default_sdes_offers();
    let sdp = build_sdp_offer(&SdpOfferInput {
        local_ip: "10.0.0.5".to_string(),
        local_rtp_port: 10_002,
        srtp_mode: SipSrtpMode::Required,
        crypto_attributes: offers.clone(),
        ..SdpOfferInput::default()
    });
    assert!(sdp.contains("m=audio 10002 RTP/SAVP"));
    assert!(sdp.contains("AES_CM_128_HMAC_SHA1_80"));
    assert!(sdp.contains("AES_CM_128_HMAC_SHA1_32"));

    let parsed = parse_sdp_answer(&sdp)?;
    assert_eq!(parsed.media_protocol, "RTP/SAVP");
    assert!(parsed.is_srtp);
    assert_eq!(parsed.crypto_attributes.len(), 2);
    assert_eq!(parsed.crypto_attributes[0].master_key, offers[0].master_key);
    assert_eq!(
        parsed.crypto_attributes[0].master_salt,
        offers[0].master_salt
    );

    let scrubbed = scrub_sdp_crypto_keys(&sdp);
    assert!(!scrubbed.contains(&offers[0].inline_key_material));
    assert!(!scrubbed.contains(&offers[1].inline_key_material));
    assert!(scrubbed.contains("inline:***REDACTED***"));

    // Off: no keys are offered even when given.
    let plain = build_sdp_offer(&SdpOfferInput {
        local_ip: "10.0.0.5".to_string(),
        local_rtp_port: 10_002,
        srtp_mode: SipSrtpMode::Off,
        crypto_attributes: offers,
        ..SdpOfferInput::default()
    });
    assert!(!plain.contains("a=crypto"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_outbound_call_speaks_and_takes_a_key_over_srtp_and_refuses_plain_rtp_when_required(
) -> TestResult {
    let pbx = udp().await?;
    let rtp = udp().await?;
    let pbx_rtp_port = port_of(&rtp)?;
    let answer_plain = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let contexts: Arc<Shared<Option<(SrtpContext, SrtpContext)>>> = Shared::new(None);
    let client_rtp: Arc<Shared<Option<String>>> = Shared::new(None);
    let decrypted_audio = Arc::new(AtomicU64::new(0));

    let rtp_task = {
        let (sock, contexts, client_rtp, decrypted_audio) = (
            Arc::clone(&rtp),
            Arc::clone(&contexts),
            Arc::clone(&client_rtp),
            Arc::clone(&decrypted_audio),
        );
        tokio::spawn(async move {
            let mut dtmf_sent = false;
            while let Some((packet, _)) = recv_from(&sock, Duration::from_secs(30)).await {
                let mut outgoing = None;
                contexts.update(|pair| {
                    let Some((rx, tx)) = pair.as_mut() else {
                        return;
                    };
                    // 12 header + 160 payload + 10 tag: authenticated, and audio.
                    if rx
                        .unprotect(&packet)
                        .is_some_and(|plain| plain.len() == 172)
                    {
                        let count = decrypted_audio.fetch_add(1, Ordering::SeqCst) + 1;
                        if !dtmf_sent && count >= 2 {
                            dtmf_sent = true;
                            if let Ok(raw) = encode_rfc4733_event_packet(&Rfc4733Event {
                                payload_type: 101,
                                digit: "1",
                                end_of_event: true,
                                volume: None,
                                duration: None,
                                sequence_number: 1,
                                timestamp: 1600,
                                ssrc: 0x7788_99aa,
                            }) {
                                outgoing = tx.protect(&raw).ok();
                            }
                        }
                    }
                });
                if let (Some(encrypted), Some(to)) = (outgoing, client_rtp.get()) {
                    let _ = sock.send_to(&encrypted, &to).await;
                }
            }
        })
    };
    let pbx_task = {
        let (pbx, answer_plain, contexts, client_rtp) = (
            Arc::clone(&pbx),
            Arc::clone(&answer_plain),
            Arc::clone(&contexts),
            Arc::clone(&client_rtp),
        );
        tokio::spawn(async move {
            while let Some((buf, from)) = recv_from(&pbx, Duration::from_secs(30)).await {
                let Ok(msg) = parse_sip_message(&buf) else {
                    continue;
                };
                let to = msg.header("to").unwrap_or_default().to_string();
                match msg.method.as_deref() {
                    Some("INVITE") => {
                        let Ok(offer) = parse_sdp_answer(&msg.body) else {
                            continue;
                        };
                        client_rtp.set(Some(format!(
                            "{}:{}",
                            offer.remote_ip, offer.remote_rtp_port
                        )));
                        let sdp = if answer_plain.load(Ordering::SeqCst) {
                            format!("v=0\r\no=pbx 1 1 IN IP4 127.0.0.1\r\ns=PlainPBX\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\nm=audio {pbx_rtp_port} RTP/AVP 0 101\r\na=rtpmap:0 PCMU/8000\r\na=rtpmap:101 telephone-event/8000\r\n")
                        } else {
                            let Some(remote) = offer.crypto_attributes.first() else {
                                continue;
                            };
                            let ours = generate_sdp_crypto_attribute(remote.tag, remote.suite);
                            let (Ok(rx), Ok(tx)) = (context(remote), context(&ours)) else {
                                continue;
                            };
                            contexts.set(Some((rx, tx)));
                            format!(
                                "v=0\r\no=pbx 1 1 IN IP4 127.0.0.1\r\ns=SrtpPBX\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\nm=audio {pbx_rtp_port} RTP/SAVP 0 101\r\na=rtpmap:0 PCMU/8000\r\na=rtpmap:101 telephone-event/8000\r\n{}\r\n",
                                format_sdp_crypto_line(&ours)
                            )
                        };
                        let _ = pbx
                            .send_to(
                                &reply(
                                    &msg,
                                    200,
                                    "OK",
                                    &format!("{to};tag=srtp200"),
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

    let client = SipClient::new(
        SipEndpointConfig {
            pbx_host: "127.0.0.1".to_string(),
            pbx_port: f64::from(port_of(&pbx)?),
            transport: SipTransportKind::Udp,
            srtp_mode: Some(SipSrtpMode::Required),
            ..SipEndpointConfig::default()
        },
        synthetic(),
    );

    let ok = client
        .place_call(SipCallInput {
            to: "+15551234567".to_string(),
            message: "Encrypted sovereign alert".to_string(),
            frame_interval_ms: Some(5.0),
            dtmf_timeout_ms: Some(500.0),
            ..SipCallInput::default()
        })
        .await?;
    assert_eq!(ok.outcome, CallOutcome::Answered, "{ok:?}");
    assert_eq!(ok.dtmf_digit.as_deref(), Some("1"));
    assert!(decrypted_audio.load(Ordering::SeqCst) >= 2);

    answer_plain.store(true, Ordering::SeqCst);
    let refused = client
        .place_call(SipCallInput {
            to: "+15551234567".to_string(),
            message: "Must fail without SRTP".to_string(),
            frame_interval_ms: Some(5.0),
            dtmf_timeout_ms: Some(200.0),
            ..SipCallInput::default()
        })
        .await?;
    assert_eq!(refused.outcome, CallOutcome::Failed);
    assert_eq!(refused.sip_status_code, 488);
    assert_eq!(
        refused.status_message,
        "SRTP is required by policy, but the remote peer did not negotiate a matching SDES-SRTP crypto suite."
    );

    rtp_task.abort();
    pbx_task.abort();
    Ok(())
}

fn invite(
    call_id: &str,
    uri: &str,
    caller_sip_port: u16,
    sdp: &str,
    branch: &str,
    tag: &str,
) -> Vec<u8> {
    serialize_sip_request(
        "INVITE",
        uri,
        &[
            (
                "Via",
                &format!("SIP/2.0/UDP 127.0.0.1:{caller_sip_port};branch={branch}"),
            ),
            ("Max-Forwards", "70"),
            ("From", &format!("<sip:+14159998888@127.0.0.1>;tag={tag}")),
            ("To", "<sip:+14150001111@127.0.0.1>"),
            ("Call-ID", call_id),
            ("CSeq", "1 INVITE"),
            (
                "Contact",
                &format!("<sip:+14159998888@127.0.0.1:{caller_sip_port}>"),
            ),
            ("Content-Type", "application/sdp"),
        ],
        Some(sdp),
    )
}

async fn final_response(sock: &tokio::net::UdpSocket) -> Result<SipMessage, common::TestError> {
    loop {
        let (buf, _) = recv_from(sock, Duration::from_secs(5))
            .await
            .ok_or("no answer")?;
        let msg = parse_sip_message(&buf)?;
        if msg.is_response && msg.code() >= 200 {
            return Ok(msg);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_inbound_call_is_bridged_over_srtp_on_both_legs_and_plain_rtp_is_refused_488(
) -> TestResult {
    // 1. A responder whose PBX speaks SDES-SRTP and echoes encrypted audio.
    let resp_sip = udp().await?;
    let resp_rtp = udp().await?;
    let resp_rtp_port = port_of(&resp_rtp)?;
    let contexts: Arc<Shared<Option<(SrtpContext, SrtpContext)>>> = Shared::new(None);
    let gateway_callee_rtp: Arc<Shared<Option<String>>> = Shared::new(None);
    let responder_frames = Arc::new(AtomicU64::new(0));
    let resp_rtp_task = {
        let (sock, contexts, to, frames) = (
            Arc::clone(&resp_rtp),
            Arc::clone(&contexts),
            Arc::clone(&gateway_callee_rtp),
            Arc::clone(&responder_frames),
        );
        tokio::spawn(async move {
            while let Some((packet, _)) = recv_from(&sock, Duration::from_secs(30)).await {
                let mut echo = None;
                contexts.update(|pair| {
                    let Some((rx, tx)) = pair.as_mut() else {
                        return;
                    };
                    if rx.unprotect(&packet).is_some() {
                        let n = frames.fetch_add(1, Ordering::SeqCst) + 1;
                        let plain = encode_rtp_packet(
                            0,
                            false,
                            n as u16,
                            n as u32 * 160,
                            0x3344_5566,
                            &[0x33; 160],
                        );
                        echo = tx.protect(&plain).ok();
                    }
                });
                if let (Some(echo), Some(to)) = (echo, to.get()) {
                    let _ = sock.send_to(&echo, &to).await;
                }
            }
        })
    };
    let resp_sip_task = {
        let (sock, contexts, to_rtp) = (
            Arc::clone(&resp_sip),
            Arc::clone(&contexts),
            Arc::clone(&gateway_callee_rtp),
        );
        tokio::spawn(async move {
            while let Some((buf, from)) = recv_from(&sock, Duration::from_secs(30)).await {
                let Ok(msg) = parse_sip_message(&buf) else {
                    continue;
                };
                let to = msg.header("to").unwrap_or_default().to_string();
                match msg.method.as_deref() {
                    Some("INVITE") => {
                        let Ok(offer) = parse_sdp_answer(&msg.body) else {
                            continue;
                        };
                        to_rtp.set(Some(format!("127.0.0.1:{}", offer.remote_rtp_port)));
                        let Some(gateway_crypto) = offer.crypto_attributes.first() else {
                            continue;
                        };
                        let ours =
                            generate_sdp_crypto_attribute(gateway_crypto.tag, gateway_crypto.suite);
                        let (Ok(rx), Ok(tx)) = (context(gateway_crypto), context(&ours)) else {
                            continue;
                        };
                        contexts.set(Some((rx, tx)));
                        let sdp = format!(
                            "v=0\r\no=resp 1 1 IN IP4 127.0.0.1\r\ns=RespSRTP\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\nm=audio {resp_rtp_port} RTP/SAVP 0 101\r\na=rtpmap:0 PCMU/8000\r\na=rtpmap:101 telephone-event/8000\r\n{}\r\n",
                            format_sdp_crypto_line(&ours)
                        );
                        let _ = sock
                            .send_to(
                                &reply(
                                    &msg,
                                    200,
                                    "OK",
                                    &format!("{to};tag=resp200"),
                                    &[("Content-Type", "application/sdp")],
                                    Some(&sdp),
                                ),
                                from,
                            )
                            .await;
                    }
                    Some("BYE") => {
                        let _ = sock
                            .send_to(&reply(&msg, 200, "OK", &to, &[], None), from)
                            .await;
                    }
                    _ => {}
                }
            }
        })
    };

    // 2. The webhook says: dial the responder.
    let hooks = HttpRecorder::start().await?;
    hooks.respond_with(|_, _| {
        json!([{"action": "dial", "to": "+15559990000", "timeoutSeconds": 5}]).to_string()
    });

    let server = SipInboundServer::new(SipInboundServerConfig {
        listen_host: Some("127.0.0.1".to_string()),
        listen_port: 0,
        transport: SipInboundTransportMode::Udp,
        local_ip: Some("127.0.0.1".to_string()),
        allowed_ips: vec!["127.0.0.1".to_string()],
        incoming_call_webhook_url: format!("{}/voice", hooks.base_url),
        gateway_secret: None,
        outbound_sip: Some(SipEndpointConfig {
            pbx_host: "127.0.0.1".to_string(),
            pbx_port: f64::from(port_of(&resp_sip)?),
            transport: SipTransportKind::Udp,
            srtp_mode: Some(SipSrtpMode::Required),
            ..SipEndpointConfig::default()
        }),
        rtp_port_min: None,
        rtp_port_max: None,
        srtp_mode: Some(SipSrtpMode::Required),
        frame_interval_ms: Some(5.0),
        tts: synthetic(),
    });
    let (inbound_port, _) = server.start().await?;
    let uri = format!("sip:+14150001111@127.0.0.1:{inbound_port}");

    let caller_sip = udp().await?;
    let caller_rtp = udp().await?;
    let caller_sip_port = port_of(&caller_sip)?;
    let caller_rtp_port = port_of(&caller_rtp)?;

    // A. A plain RTP/AVP offer: 488 Not Acceptable Here.
    let plain = build_sdp_offer(&SdpOfferInput {
        local_ip: "127.0.0.1".to_string(),
        local_rtp_port: caller_rtp_port,
        ..SdpOfferInput::default()
    });
    caller_sip
        .send_to(
            &invite(
                "srtp-reject-plain@127.0.0.1",
                &uri,
                caller_sip_port,
                &plain,
                "z9hG4bKplain488",
                "cplain",
            ),
            ("127.0.0.1", inbound_port),
        )
        .await?;
    let refused = final_response(&caller_sip).await?;
    assert_eq!(refused.code(), 488);
    assert_eq!(
        refused.reason_phrase.as_deref(),
        Some("Not Acceptable Here")
    );

    // B. An SDES-SRTP offer: answered, and bridged to the responder.
    let caller_crypto = generate_sdp_crypto_attribute(1, SrtpCryptoSuite::AesCm128HmacSha1_80);
    let srtp_offer = build_sdp_offer(&SdpOfferInput {
        local_ip: "127.0.0.1".to_string(),
        local_rtp_port: caller_rtp_port,
        srtp_mode: SipSrtpMode::Required,
        crypto_attributes: vec![caller_crypto.clone()],
        ..SdpOfferInput::default()
    });
    caller_sip
        .send_to(
            &invite(
                "srtp-bridge-call@127.0.0.1",
                &uri,
                caller_sip_port,
                &srtp_offer,
                "z9hG4bKsrtp200",
                "csrtp",
            ),
            ("127.0.0.1", inbound_port),
        )
        .await?;
    let answered = final_response(&caller_sip).await?;
    assert_eq!(answered.code(), 200);
    let answer = parse_sdp_answer(&answered.body)?;
    assert_eq!(answer.media_protocol, "RTP/SAVP");
    assert_eq!(answer.crypto_attributes.len(), 1);
    assert_eq!(answer.crypto_attributes[0].tag, 1);
    assert_ne!(
        answer.crypto_attributes[0].master_key,
        caller_crypto.master_key
    );

    let mut caller_tx = context(&caller_crypto)?;
    let mut caller_rx = context(&answer.crypto_attributes[0])?;
    let gateway_rtp = format!("{}:{}", answer.remote_ip, answer.remote_rtp_port);
    let mut heard_echo = false;
    for seq in 1..=40_u16 {
        let frame = encode_rtp_packet(
            0,
            seq == 1,
            seq,
            u32::from(seq) * 160,
            0x9988_7766,
            &[0x44; 160],
        );
        caller_rtp
            .send_to(&caller_tx.protect(&frame)?, &gateway_rtp)
            .await?;
        while let Some((packet, _)) = recv_from(&caller_rtp, Duration::from_millis(20)).await {
            if caller_rx
                .unprotect(&packet)
                .is_some_and(|plain| plain[12..].iter().all(|b| *b == 0x33))
            {
                heard_echo = true;
            }
        }
        if heard_echo {
            break;
        }
    }
    assert!(
        responder_frames.load(Ordering::SeqCst) >= 1,
        "the responder got no SRTP the caller sent"
    );
    assert!(heard_echo, "the caller got no SRTP the responder sent back");

    let bye = serialize_sip_request(
        "BYE",
        &uri,
        &[
            (
                "Via",
                &format!("SIP/2.0/UDP 127.0.0.1:{caller_sip_port};branch=z9hG4bKbyesrtp"),
            ),
            ("Max-Forwards", "70"),
            ("From", "<sip:+14159998888@127.0.0.1>;tag=csrtp"),
            ("To", answered.header("to").unwrap_or_default()),
            ("Call-ID", "srtp-bridge-call@127.0.0.1"),
            ("CSeq", "2 BYE"),
        ],
        None,
    );
    caller_sip
        .send_to(&bye, ("127.0.0.1", inbound_port))
        .await?;
    let bye_ok = final_response(&caller_sip).await?;
    assert_eq!(bye_ok.code(), 200);

    resp_rtp_task.abort();
    resp_sip_task.abort();
    server.stop().await;
    Ok(())
}
