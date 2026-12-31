//! The inbound server's tests, ported from `Tests/SipInboundServer.test.ts`:
//! SIP users, OPTIONS and the allowed peers, an inbound UDP call that
//! speaks a greeting, moves on from a busy responder to one who answers in
//! PCMA and bridges the audio both ways, and a caller who hangs up over TCP
//! while the responder's phone rings. A caller may also hang up before
//! anybody's phone does.
use crate::common;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::common::calls::{inbound_config, ring, Caller, People, Voice, ANSWERS, BUSY};
use crate::common::{
    ack, eventually, port_of, recv_from, reply, udp, HttpRecorder, Shared, TestResult,
};
use ou_sip_gateway::g711::{encode_alaw, encode_mulaw, generate_sine_tone_pcm16};
use ou_sip_gateway::inbound::{
    extract_sip_user, SipInboundServer, SipInboundServerConfig, SipInboundTransportMode,
};
use ou_sip_gateway::rtp::encode_rtp_packet;
use ou_sip_gateway::sdp::{build_sdp_offer, parse_sdp_answer, SdpOfferInput};
use ou_sip_gateway::sip_message::{
    extract_sip_stream_messages, parse_sip_message, serialize_sip_request, SipMessage,
};
use ou_sip_gateway::transport::{SipEndpointConfig, SipTransportKind};
use ou_sip_gateway::tts::{TtsBackendKind, TtsEngine, TtsEngineConfig, TtsPreference};
use ou_sip_gateway::verify_gateway_signature;
use ou_sip_gateway::webhook::Patience;

const SECRET: &str = "inbound-sip-hmac-secret";

fn synthetic() -> Arc<TtsEngine> {
    Arc::new(TtsEngine::new(TtsEngineConfig {
        engine_preference: TtsPreference::Only(TtsBackendKind::Synthetic),
        ..TtsEngineConfig::default()
    }))
}

fn config(webhook: String, transport: SipInboundTransportMode) -> SipInboundServerConfig {
    SipInboundServerConfig {
        listen_host: Some("127.0.0.1".to_string()),
        listen_port: 0,
        transport,
        local_ip: None,
        allowed_ips: vec!["127.0.0.1".to_string()],
        incoming_call_webhook_url: webhook,
        gateway_secret: Some(SECRET.to_string()),
        outbound_sip: None,
        rtp_port_min: None,
        rtp_port_max: None,
        srtp_mode: None,
        frame_interval_ms: None,
        tts: synthetic(),
    }
}

fn outbound(port: u16) -> SipEndpointConfig {
    SipEndpointConfig {
        pbx_host: "127.0.0.1".to_string(),
        pbx_port: f64::from(port),
        transport: SipTransportKind::Udp,
        from_number: Some("+14155550100".to_string()),
        ..SipEndpointConfig::default()
    }
}

#[test]
fn sip_users_and_phone_numbers_come_out_of_headers_and_uris() {
    assert_eq!(
        extract_sip_user("\"Alice\" <sip:+14155550100@wazo.corp.local>;tag=123"),
        "+14155550100"
    );
    assert_eq!(extract_sip_user("sips:1001@pbx.internal:5061"), "1001");
    assert_eq!(extract_sip_user("invalid"), "");
}

async fn options(port: u16, call_id: &str) -> Result<SipMessage, common::TestError> {
    let sock = udp().await?;
    let request = serialize_sip_request(
        "OPTIONS",
        &format!("sip:127.0.0.1:{port}"),
        &[
            (
                "Via",
                &format!(
                    "SIP/2.0/UDP 127.0.0.1:{};branch=z9hG4bKopt",
                    port_of(&sock)?
                ),
            ),
            ("From", "<sip:wazo@127.0.0.1>;tag=f1"),
            ("To", "<sip:oneuptime@127.0.0.1>"),
            ("Call-ID", call_id),
            ("CSeq", "1 OPTIONS"),
        ],
        None,
    );
    sock.send_to(&request, ("127.0.0.1", port)).await?;
    let (buf, _) = recv_from(&sock, Duration::from_secs(2))
        .await
        .ok_or("no answer")?;
    Ok(parse_sip_message(&buf)?)
}

#[tokio::test]
async fn options_is_answered_and_peers_not_allowed_are_refused() -> TestResult {
    let hooks = HttpRecorder::start().await?;
    let mut blocked = config(
        format!("{}/voice", hooks.base_url),
        SipInboundTransportMode::Udp,
    );
    blocked.allowed_ips = vec!["10.99.99.99".to_string()];
    let server = SipInboundServer::new(blocked);
    let (udp_port, tcp_port) = server.start().await?;
    assert_eq!(tcp_port, 0);
    let refused = options(udp_port, "opt-blocked@127.0.0.1").await?;
    assert_eq!(refused.status_code, Some(403));
    assert_eq!(refused.reason_phrase.as_deref(), Some("Forbidden"));
    server.stop().await;

    // Empty allowed_ips MUST fail closed with 403 Forbidden.
    let mut empty_allowlist = config(
        format!("{}/voice", hooks.base_url),
        SipInboundTransportMode::Udp,
    );
    empty_allowlist.allowed_ips = Vec::new();
    let closed_server = SipInboundServer::new(empty_allowlist);
    let (closed_udp_port, _) = closed_server.start().await?;
    let refused_empty = options(closed_udp_port, "opt-empty@127.0.0.1").await?;
    assert_eq!(refused_empty.status_code, Some(403));
    assert_eq!(refused_empty.reason_phrase.as_deref(), Some("Forbidden"));
    closed_server.stop().await;

    let mut blocked = config(
        format!("{}/voice", hooks.base_url),
        SipInboundTransportMode::Udp,
    );
    blocked.allowed_ips = vec!["10.99.99.99".to_string()];
    let server = SipInboundServer::new(blocked);
    let (_udp_port2, _) = server.start().await?;
    assert!(refused.header("to").unwrap_or_default().contains(";tag="));
    server.stop().await;

    let mut allowed = config(
        format!("{}/voice", hooks.base_url),
        SipInboundTransportMode::Udp,
    );
    allowed.allowed_ips = vec!["127.0.0.1".to_string()];
    let server = SipInboundServer::new(allowed);
    let (udp_port, _) = server.start().await?;
    let answered = options(udp_port, "opt-ok@127.0.0.1").await?;
    assert_eq!(answered.status_code, Some(200));
    assert!(answered
        .header("allow")
        .unwrap_or_default()
        .contains("INVITE"));
    assert_eq!(answered.header("call-id"), Some("opt-ok@127.0.0.1"));
    server.stop().await;
    Ok(())
}

#[tokio::test]
async fn other_methods_get_405_and_an_offer_without_audio_488() -> TestResult {
    let hooks = HttpRecorder::start().await?;
    let server = SipInboundServer::new(config(
        format!("{}/voice", hooks.base_url),
        SipInboundTransportMode::Udp,
    ));
    let (port, _) = server.start().await?;
    let sock = udp().await?;
    let via = format!("SIP/2.0/UDP 127.0.0.1:{};branch=z9hG4bKx", port_of(&sock)?);
    for (method, body, expected) in [("SUBSCRIBE", None, 405), ("INVITE", Some("v=0\r\n"), 488)] {
        let request = serialize_sip_request(
            method,
            "sip:100@127.0.0.1",
            &[
                ("Via", &via),
                ("From", "<sip:a@b>;tag=1"),
                ("To", "<sip:100@127.0.0.1>"),
                ("Call-ID", &format!("{method}@test")),
                ("CSeq", &format!("1 {method}")),
            ],
            body,
        );
        sock.send_to(&request, ("127.0.0.1", port)).await?;
        loop {
            let (buf, _) = recv_from(&sock, Duration::from_secs(2))
                .await
                .ok_or("no answer")?;
            let answer = parse_sip_message(&buf)?;
            if answer.code() >= 200 {
                assert_eq!(answer.code(), expected, "{method}");
                break;
            }
        }
    }
    assert!(hooks.recorded().is_empty());
    server.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_inbound_call_greets_escalates_past_a_busy_responder_and_bridges_pcmu_to_pcma(
) -> TestResult {
    // 1. The PBX of the responders: #1 is busy, #2 answers in PCMA.
    let pbx = udp().await?;
    let eng2_rtp = udp().await?;
    let eng2_rtp_port = port_of(&eng2_rtp)?;
    let eng2_received: Arc<Shared<Vec<Vec<u8>>>> = Shared::new(Vec::new());
    let eng2_sent_bye = Arc::new(AtomicBool::new(false));
    let eng2_rtp_task = {
        let (sock, received) = (Arc::clone(&eng2_rtp), Arc::clone(&eng2_received));
        tokio::spawn(async move {
            while let Some((packet, _)) = recv_from(&sock, Duration::from_secs(30)).await {
                received.update(|all| all.push(packet));
            }
        })
    };
    let pbx_task = {
        let (pbx, eng2_rtp, sent_bye) = (
            Arc::clone(&pbx),
            Arc::clone(&eng2_rtp),
            Arc::clone(&eng2_sent_bye),
        );
        tokio::spawn(async move {
            while let Some((buf, from)) = recv_from(&pbx, Duration::from_secs(30)).await {
                let Ok(msg) = parse_sip_message(&buf) else {
                    continue;
                };
                if msg.method.as_deref() != Some("INVITE") {
                    continue;
                }
                let to = msg.header("to").unwrap_or_default().to_string();
                if extract_sip_user(msg.request_uri.as_deref().unwrap_or_default())
                    == "+15550001001"
                {
                    let _ = pbx
                        .send_to(
                            &reply(
                                &msg,
                                486,
                                "Busy Here",
                                &format!("{to};tag=eng1busy"),
                                &[],
                                None,
                            ),
                            from,
                        )
                        .await;
                    continue;
                }
                let Ok(offer) = parse_sdp_answer(&msg.body) else {
                    continue;
                };
                let gateway_rtp = format!("{}:{}", offer.remote_ip, offer.remote_rtp_port);
                let sdp = format!(
                    "v=0\r\no=wazo 1 1 IN IP4 127.0.0.1\r\ns=Engineer2\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\nm=audio {eng2_rtp_port} RTP/AVP 8\r\na=rtpmap:8 PCMA/8000\r\n"
                );
                let tagged = format!("{to};tag=eng2ok");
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
                let (pbx, eng2_rtp, sent_bye) = (
                    Arc::clone(&pbx),
                    Arc::clone(&eng2_rtp),
                    Arc::clone(&sent_bye),
                );
                let caller_from = msg.header("from").unwrap_or_default().to_string();
                let call_id = msg.header("call-id").unwrap_or_default().to_string();
                tokio::spawn(async move {
                    // Two PCMA frames from the responder to the caller, then a hang-up.
                    tokio::time::sleep(Duration::from_millis(30)).await;
                    let alaw =
                        encode_alaw(&generate_sine_tone_pcm16(20.0, 600.0, 8000.0, 10_000.0));
                    let packet = encode_rtp_packet(8, true, 10, 160, 0x2222_2222, &alaw);
                    let _ = eng2_rtp.send_to(&packet, &gateway_rtp).await;
                    tokio::time::sleep(Duration::from_millis(90)).await;
                    let bye = serialize_sip_request(
                        "BYE",
                        &format!("sip:oneuptime@{from}"),
                        &[
                            ("Via", "SIP/2.0/UDP 127.0.0.1:1;branch=z9hG4bKeng2bye"),
                            ("From", &tagged),
                            ("To", &caller_from),
                            ("Call-ID", &call_id),
                            ("CSeq", "2 BYE"),
                        ],
                        None,
                    );
                    sent_bye.store(true, Ordering::SeqCst);
                    let _ = pbx.send_to(&bye, from).await;
                });
            }
        })
    };

    // 2. OneUptime's Incoming Call Policy.
    let hooks = HttpRecorder::start().await?;
    let base = hooks.base_url.clone();
    hooks.respond_with(move |path, body| {
        let actions = match path {
            "/voice" => json!([
                {"action": "say", "text": "Connecting you to on call", "language": "en-US"},
                {"action": "dial", "to": "+15550001001", "from": "+14155550100", "timeoutSeconds": 5,
                 "statusCallbackUrl": format!("{base}/dial-status/step1")},
            ]),
            "/dial-status/step1" if body["status"] == "busy" => json!([
                {"action": "say", "text": "Trying next engineer", "language": "en-US"},
                {"action": "dial", "to": "+15550001002", "from": "+14155550100", "timeoutSeconds": 5,
                 "statusCallbackUrl": format!("{base}/dial-status/step2")},
            ]),
            _ => json!([{"action": "hangup"}]),
        };
        actions.to_string()
    });

    // 3. The gateway.
    let mut inbound_config = config(
        format!("{}/voice", hooks.base_url),
        SipInboundTransportMode::Udp,
    );
    inbound_config.frame_interval_ms = Some(5.0);
    inbound_config.outbound_sip = Some(outbound(port_of(&pbx)?));
    let server = SipInboundServer::new(inbound_config);
    let (inbound_port, _) = server.start().await?;

    // 4. The caller's PBX: INVITE in PCMU, RTP, and the BYE it is sent.
    let caller_sip = udp().await?;
    let caller_rtp = udp().await?;
    let caller_sip_port = port_of(&caller_sip)?;
    let caller_rtp_port = port_of(&caller_rtp)?;
    let caller_received: Arc<Shared<Vec<Vec<u8>>>> = Shared::new(Vec::new());
    let gateway_rtp: Arc<Shared<Option<String>>> = Shared::new(None);
    let caller_got_bye = Arc::new(AtomicBool::new(false));
    let caller_rtp_task = {
        let (sock, received, gateway_rtp, got_bye) = (
            Arc::clone(&caller_rtp),
            Arc::clone(&caller_received),
            Arc::clone(&gateway_rtp),
            Arc::clone(&caller_got_bye),
        );
        tokio::spawn(async move {
            let mulaw = encode_mulaw(&generate_sine_tone_pcm16(20.0, 440.0, 8000.0, 10_000.0));
            let mut seq: u16 = 1;
            let mut ticker = tokio::time::interval(Duration::from_millis(15));
            loop {
                tokio::select! {
                    received_packet = recv_from(&sock, Duration::from_secs(30)) => {
                        let Some((packet, _)) = received_packet else { return };
                        received.update(|all| all.push(packet));
                    }
                    _ = ticker.tick() => {
                        if got_bye.load(Ordering::SeqCst) { continue }
                        let Some(to) = gateway_rtp.get() else { continue };
                        let packet = encode_rtp_packet(0, seq == 1, seq, u32::from(seq) * 160, 0x1111_1111, &mulaw);
                        seq += 1;
                        let _ = sock.send_to(&packet, &to).await;
                    }
                }
            }
        })
    };

    let offer = build_sdp_offer(&SdpOfferInput {
        local_ip: "127.0.0.1".to_string(),
        local_rtp_port: caller_rtp_port,
        ..SdpOfferInput::default()
    });
    let invite = serialize_sip_request(
        "INVITE",
        &format!("sip:+14155550100@127.0.0.1:{inbound_port}"),
        &[
            (
                "Via",
                &format!("SIP/2.0/UDP 127.0.0.1:{caller_sip_port};branch=z9hG4bKinv1"),
            ),
            ("From", "<sip:+19998887777@wazo.local>;tag=caller1"),
            ("To", "<sip:+14155550100@127.0.0.1>"),
            ("Call-ID", "inbound-call-1@wazo.local"),
            ("CSeq", "1 INVITE"),
            (
                "Contact",
                &format!("<sip:+19998887777@127.0.0.1:{caller_sip_port}>"),
            ),
            ("Content-Type", "application/sdp"),
        ],
        Some(&offer),
    );
    caller_sip
        .send_to(&invite, ("127.0.0.1", inbound_port))
        .await?;

    let mut saw_200 = false;
    let mut provisional = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline {
        let Some((buf, _)) = recv_from(&caller_sip, Duration::from_secs(10)).await else {
            break;
        };
        let msg = parse_sip_message(&buf)?;
        if msg.is_response && msg.code() < 200 {
            provisional.push(msg.code());
        } else if msg.is_response && msg.code() == 200 && !saw_200 {
            saw_200 = true;
            assert_eq!(msg.header("content-type"), Some("application/sdp"));
            let contact = msg.header("contact").unwrap_or_default().to_string();
            assert_eq!(
                contact,
                format!("<sip:+14155550100@127.0.0.1:{inbound_port}>")
            );
            let answer = parse_sdp_answer(&msg.body)?;
            assert_eq!(answer.media_protocol, "RTP/AVP");
            assert_eq!(answer.codec_payload_type, 0);
            assert_eq!(answer.telephone_event_payload_type, Some(101));
            gateway_rtp.set(Some(format!(
                "{}:{}",
                answer.remote_ip, answer.remote_rtp_port
            )));
            let ack = serialize_sip_request(
                "ACK",
                &format!("sip:+14155550100@127.0.0.1:{inbound_port}"),
                &[
                    (
                        "Via",
                        &format!("SIP/2.0/UDP 127.0.0.1:{caller_sip_port};branch=z9hG4bKack1"),
                    ),
                    ("From", "<sip:+19998887777@wazo.local>;tag=caller1"),
                    ("To", msg.header("to").unwrap_or_default()),
                    ("Call-ID", "inbound-call-1@wazo.local"),
                    ("CSeq", "1 ACK"),
                ],
                None,
            );
            caller_sip
                .send_to(&ack, ("127.0.0.1", inbound_port))
                .await?;
        } else if !msg.is_response && msg.method.as_deref() == Some("BYE") {
            caller_got_bye.store(true, Ordering::SeqCst);
            assert_eq!(
                msg.request_uri.as_deref(),
                Some(format!("sip:+19998887777@127.0.0.1:{caller_sip_port}").as_str())
            );
            assert_eq!(
                msg.header("to"),
                Some("<sip:+19998887777@wazo.local>;tag=caller1")
            );
            assert_eq!(msg.header("cseq"), Some("1 BYE"));
            caller_sip
                .send_to(
                    &reply(
                        &msg,
                        200,
                        "OK",
                        msg.header("to").unwrap_or_default(),
                        &[],
                        None,
                    ),
                    ("127.0.0.1", inbound_port),
                )
                .await?;
            break;
        }
    }
    assert!(saw_200);
    assert_eq!(provisional, vec![100, 180]);

    // The webhook chain, signed.
    let voice = hooks.find("/voice").ok_or("no /voice webhook")?;
    assert!(verify_gateway_signature(
        &voice.raw_body,
        voice.signature.as_deref(),
        Some(SECRET)
    ));
    assert_eq!(
        voice.json,
        json!({"callId": "inbound-call-1@wazo.local", "from": "+19998887777", "to": "+14155550100"})
    );
    let step1 = hooks.find("/dial-status/step1").ok_or("no step1")?;
    assert_eq!(step1.json["status"], "busy");
    assert_eq!(
        step1.raw_body,
        r#"{"callId":"inbound-call-1@wazo.local","status":"busy","duration":0,"callerHungUp":false}"#
    );
    let step2 = hooks.find("/dial-status/step2").ok_or("no step2")?;
    assert_eq!(step2.json["status"], "completed");
    assert_eq!(step2.json["callerHungUp"], false);
    assert!(step2.json["duration"].as_u64().unwrap_or_default() >= 1);
    assert!(eng2_sent_bye.load(Ordering::SeqCst));
    assert!(caller_got_bye.load(Ordering::SeqCst));

    // Audio both ways, and PCMU (0) turned into PCMA (8) for the responder.
    assert!(eventually(Duration::from_secs(1), || !eng2_received.get().is_empty()).await);
    let to_caller = caller_received.get();
    assert!(!to_caller.is_empty());
    assert!(to_caller.iter().all(|packet| packet[1] & 0x7f == 0));
    let to_responder = eng2_received.get();
    assert_eq!(to_responder[0][1] & 0x7f, 8);

    caller_rtp_task.abort();
    eng2_rtp_task.abort();
    pbx_task.abort();
    server.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_caller_who_hangs_up_over_tcp_while_it_rings_cancels_the_responders_leg() -> TestResult {
    let saw_invite = Arc::new(AtomicBool::new(false));
    let saw_cancel = Arc::new(AtomicBool::new(false));
    let cancel_cseq: Arc<Shared<Option<String>>> = Shared::new(None);
    let eng_pbx = udp().await?;
    let pbx_task = {
        let (pbx, saw_invite, saw_cancel, cancel_cseq) = (
            Arc::clone(&eng_pbx),
            Arc::clone(&saw_invite),
            Arc::clone(&saw_cancel),
            Arc::clone(&cancel_cseq),
        );
        tokio::spawn(async move {
            while let Some((buf, from)) = recv_from(&pbx, Duration::from_secs(30)).await {
                let Ok(msg) = parse_sip_message(&buf) else {
                    continue;
                };
                let to = msg.header("to").unwrap_or_default().to_string();
                match msg.method.as_deref() {
                    Some("INVITE") => {
                        saw_invite.store(true, Ordering::SeqCst);
                        // It rings and rings.
                        let _ = pbx
                            .send_to(
                                &reply(&msg, 180, "Ringing", &format!("{to};tag=ring1"), &[], None),
                                from,
                            )
                            .await;
                    }
                    Some("CANCEL") => {
                        cancel_cseq.set(msg.header("cseq").map(str::to_string));
                        saw_cancel.store(true, Ordering::SeqCst);
                        let _ = pbx
                            .send_to(&reply(&msg, 200, "OK", &to, &[], None), from)
                            .await;
                    }
                    _ => {}
                }
            }
        })
    };

    let hooks = HttpRecorder::start().await?;
    let base = hooks.base_url.clone();
    hooks.respond_with(move |path, _| {
        if path == "/voice" {
            json!([{"action": "dial", "to": "+15550009999", "from": "+14155550100", "timeoutSeconds": 10,
                    "statusCallbackUrl": format!("{base}/dial-status/cancel-test")}])
            .to_string()
        } else {
            json!([{"action": "hangup"}]).to_string()
        }
    });

    let mut inbound_config = config(
        format!("{}/voice", hooks.base_url),
        SipInboundTransportMode::Tcp,
    );
    inbound_config.outbound_sip = Some(SipEndpointConfig {
        from_number: None,
        ..outbound(port_of(&eng_pbx)?)
    });
    let server = SipInboundServer::new(inbound_config);
    let (udp_port, tcp_port) = server.start().await?;
    assert_eq!(udp_port, 0);

    let mut client = tokio::net::TcpStream::connect(("127.0.0.1", tcp_port)).await?;
    let local_port = client.local_addr()?.port();
    let invite = serialize_sip_request(
        "INVITE",
        &format!("sip:+14155550100@127.0.0.1:{tcp_port}"),
        &[
            (
                "Via",
                &format!("SIP/2.0/TCP 127.0.0.1:{local_port};branch=z9hG4bKtcp1"),
            ),
            ("From", "<sip:+18881112222@pbx.local>;tag=tcpcaller"),
            ("To", "<sip:+14155550100@127.0.0.1>"),
            ("Call-ID", "tcp-cancel-call@pbx.local"),
            ("CSeq", "1 INVITE"),
            ("Content-Type", "application/sdp"),
        ],
        Some(&build_sdp_offer(&SdpOfferInput {
            local_ip: "127.0.0.1".to_string(),
            local_rtp_port: 19_990,
            ..SdpOfferInput::default()
        })),
    );
    client.write_all(&invite).await?;

    let mut buf = Vec::new();
    let mut chunk = [0_u8; 8192];
    let answered_to = loop {
        let len = tokio::time::timeout(Duration::from_secs(5), client.read(&mut chunk)).await??;
        if len == 0 {
            return Err("the gateway closed the connection".into());
        }
        buf.extend_from_slice(&chunk[..len]);
        let (messages, remainder) = extract_sip_stream_messages(&buf);
        buf = remainder;
        if let Some(ok) = messages.iter().find(|m| m.is_response && m.code() == 200) {
            client.write_all(&ack(ok)).await?;
            break ok.header("to").unwrap_or_default().to_string();
        }
    };
    assert!(eventually(Duration::from_secs(2), || saw_invite.load(Ordering::SeqCst)).await);

    let bye = serialize_sip_request(
        "BYE",
        &format!("sip:+14155550100@127.0.0.1:{tcp_port}"),
        &[
            (
                "Via",
                &format!("SIP/2.0/TCP 127.0.0.1:{local_port};branch=z9hG4bKtcpbye"),
            ),
            ("From", "<sip:+18881112222@pbx.local>;tag=tcpcaller"),
            ("To", &answered_to),
            ("Call-ID", "tcp-cancel-call@pbx.local"),
            ("CSeq", "2 BYE"),
        ],
        None,
    );
    client.write_all(&bye).await?;

    let canceled = hooks
        .wait_for("/dial-status/cancel-test", Duration::from_secs(3))
        .await
        .ok_or("no dial status")?;
    assert!(eventually(Duration::from_secs(2), || saw_cancel.load(Ordering::SeqCst)).await);
    // The CANCEL names the INVITE's sequence number.
    assert_eq!(cancel_cseq.get().as_deref(), Some("1 CANCEL"));
    assert_eq!(canceled.json["status"], "canceled");
    assert_eq!(canceled.json["callerHungUp"], true);

    // The BYE was answered 200 OK with the dialog's To.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    let mut bye_ok = None;
    while bye_ok.is_none() && tokio::time::Instant::now() < deadline {
        let (messages, remainder) = extract_sip_stream_messages(&buf);
        buf = remainder;
        bye_ok = messages
            .into_iter()
            .find(|m| m.is_response && m.header("cseq") == Some("2 BYE"));
        if bye_ok.is_none() {
            if let Ok(Ok(len)) =
                tokio::time::timeout(Duration::from_millis(200), client.read(&mut chunk)).await
            {
                buf.extend_from_slice(&chunk[..len]);
            }
        }
    }
    let bye_ok = bye_ok.ok_or("no 200 OK to the BYE")?;
    assert_eq!(bye_ok.code(), 200);
    assert_eq!(bye_ok.header("to"), Some(answered_to.as_str()));

    pbx_task.abort();
    server.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_webhook_that_answers_no_steps_until_the_patience_is_over_hangs_up() -> TestResult {
    let hooks = HttpRecorder::start().await?;
    // TwiML, which is no list of steps.
    hooks.respond_with(|_, _| "<Response><Hangup/></Response>".to_string());
    let server = SipInboundServer::with_patience(
        config(
            format!("{}/voice", hooks.base_url),
            SipInboundTransportMode::Udp,
        ),
        Patience {
            asks_for: Duration::from_millis(500),
            pause: Duration::from_millis(100),
            ..Patience::default()
        },
    );
    let (port, _) = server.start().await?;
    let caller = udp().await?;
    let caller_port = port_of(&caller)?;
    let invite = serialize_sip_request(
        "INVITE",
        &format!("sip:200@127.0.0.1:{port}"),
        &[
            (
                "Via",
                &format!("SIP/2.0/UDP 127.0.0.1:{caller_port};branch=z9hG4bKw"),
            ),
            ("From", "sip:300@pbx;tag=c"),
            ("To", "<sip:200@127.0.0.1>"),
            ("Call-ID", "webhook-fails@pbx"),
            ("CSeq", "1 INVITE"),
            ("Content-Type", "application/sdp"),
        ],
        Some("v=0\r\nc=IN IP4 127.0.0.1\r\nm=audio 4000 RTP/AVP 8\r\n"),
    );
    caller.send_to(&invite, ("127.0.0.1", port)).await?;
    let mut answer: Option<Value> = None;
    while let Some((buf, _)) = recv_from(&caller, Duration::from_secs(3)).await {
        let msg = parse_sip_message(&buf)?;
        if msg.is_response && msg.code() == 200 {
            let sdp = parse_sdp_answer(&msg.body)?;
            answer =
                Some(json!({"pt": sdp.codec_payload_type, "te": sdp.telephone_event_payload_type}));
            caller.send_to(&ack(&msg), ("127.0.0.1", port)).await?;
        }
        if msg.method.as_deref() == Some("BYE") {
            // No Contact: the BYE goes to the From's URI.
            assert_eq!(msg.request_uri.as_deref(), Some("sip:300@pbx"));
            break;
        }
    }
    // PCMA, as offered, and no telephone-event, as none was offered.
    assert_eq!(answer, Some(json!({"pt": 8, "te": null})));
    let voice = hooks.find("/voice").ok_or("no webhook")?;
    assert_eq!(voice.json["from"], "300");
    server.stop().await;
    Ok(())
}

/// A policy may ring many phones, and all of them again. The caller hears that nobody answered once
/// the last one has rung (#18729).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_long_policy_is_rung_to_its_end() -> TestResult {
    const PHONES: usize = 40;
    let (people, voice) = (People::on_call().await?, Voice::new("en_US")?);
    let oneuptime = HttpRecorder::start().await?;
    let base = oneuptime.base_url.clone();
    oneuptime.respond_with(move |path, _| {
        let rung = path.strip_prefix("/dial-status/");
        let rung = rung.and_then(|rung| rung.parse().ok()).unwrap_or(0);
        if rung < PHONES {
            let status_url = format!("{base}/dial-status/{}", rung + 1);
            return ring("Next.", "en-US", BUSY, &status_url).to_string();
        }
        json!([
            {"action": "say", "text": "Nobody answered.", "language": "en-US"},
            {"action": "hangup"},
        ])
        .to_string()
    });
    let webhook = format!("{}/voice", oneuptime.base_url);
    let gateway = SipInboundServer::new(inbound_config(webhook, &people, &voice));
    let (sip_port, _) = gateway.start().await?;

    let (caller, _) = Caller::call(sip_port, "long-policy@pbx.example").await?;
    assert!(caller.is_hung_up_on(Duration::from_secs(60)).await?);
    assert!(people.rung.get().len() >= PHONES);
    let said = voice.said();
    let last = said.last().map(String::as_str).unwrap_or_default();
    assert!(last.ends_with(": Nobody answered."), "{said:?}");
    gateway.stop().await;
    Ok(())
}

/// No phone rings while a text is read, so only the gateway knows that the caller hung up then.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn oneuptime_hears_of_a_caller_who_hangs_up_while_a_text_is_read() -> TestResult {
    let long = "Please wait while we connect you to the on-call engineer. ".repeat(5);
    for (first_text, cut_short, rung) in [
        (long.as_str(), "/dial-status/first", vec![]),
        ("Hello.", "/dial-status/second", vec![BUSY.to_string()]),
    ] {
        let (people, voice) = (People::on_call().await?, Voice::new("en_US")?);
        let oneuptime = HttpRecorder::start().await?;
        let base = oneuptime.base_url.clone();
        let (first_text, long) = (first_text.to_string(), long.clone());
        oneuptime.respond_with(move |path, _| {
            let (text, person, status) = match path {
                "/voice" => (&first_text, BUSY, "first"),
                _ => (&long, ANSWERS, "second"),
            };
            let status_url = format!("{base}/dial-status/{status}");
            ring(text, "en-US", person, &status_url).to_string()
        });
        let webhook = format!("{}/voice", oneuptime.base_url);
        let gateway = SipInboundServer::new(SipInboundServerConfig {
            frame_interval_ms: None,
            tts: synthetic(),
            ..inbound_config(webhook, &people, &voice)
        });
        let (sip_port, _) = gateway.start().await?;

        let (caller, _) = Caller::call(sip_port, "gives-up@pbx.example").await?;
        let is_read = if rung.is_empty() {
            "/voice"
        } else {
            "/dial-status/first"
        };
        let wait = Duration::from_secs(10);
        let asked = oneuptime.wait_for(is_read, wait).await;
        asked.ok_or("OneUptime was not asked")?;
        tokio::time::sleep(Duration::from_millis(300)).await;
        caller.hang_up().await?;

        let told = oneuptime.wait_for(cut_short, Duration::from_secs(2)).await;
        let told = told.ok_or("OneUptime was not told")?;
        assert_eq!(told.json["status"], "canceled");
        assert_eq!(told.json["callerHungUp"], true);
        assert_eq!(told.json["callId"], "gives-up@pbx.example");
        gateway.stop().await;
        assert_eq!(people.rung.get(), rung);
        let times = |path: &str| {
            let recorded = oneuptime.recorded();
            recorded
                .iter()
                .filter(|request| request.path == path)
                .count()
        };
        assert_eq!(times(cut_short), 1);
    }
    Ok(())
}
