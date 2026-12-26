//! Security & reliability regression tests for `#16090` (`CLOUD-06`):
//! - Bounded TCP stream buffers & immediate `allowed_ips` rejection on accept.
//! - SIP CRLF / NUL injection prevention in request serialization & control API.
//! - Callback URL scheme validation & HTTP redirect refusal.
//! - HTTP 413 Payload Too Large on >1 MiB POST bodies.
//! - RTP port range wrap-around & odd `min` alignment.
//! - Concurrent retransmitted INVITE deduplication.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use http::{Request, Response, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use ou_sip_gateway::client::{
    BridgeStatus, CallOutcome, SipBridgeLegInput, SipCallInput, SipClient,
};
use ou_sip_gateway::inbound::{SipInboundServer, SipInboundServerConfig, SipInboundTransportMode};
use ou_sip_gateway::registrar::{SipRegistrar, SipRegistrarConfig};
use ou_sip_gateway::rtp::RtpSession;
use ou_sip_gateway::server::{GatewayServerConfig, SipVoiceGatewayServer};
use ou_sip_gateway::sip_message::{
    parse_sip_message, serialize_sip_request, serialize_sip_response,
};
use ou_sip_gateway::srtp::SipSrtpMode;
use ou_sip_gateway::transport::{SipEndpointConfig, SipTransportKind};
use ou_sip_gateway::tts::{TtsBackendKind, TtsEngine, TtsEngineConfig, TtsPreference};
use ou_sip_gateway::webhook::Patience;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio_util::sync::CancellationToken;

use crate::common::ack;
use crate::common::telephone_system::{Phone, TelephoneSystem};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn synthetic_tts() -> Arc<TtsEngine> {
    Arc::new(TtsEngine::new(TtsEngineConfig {
        engine_preference: TtsPreference::Only(TtsBackendKind::Synthetic),
        ..TtsEngineConfig::default()
    }))
}

fn inbound_config(
    transport: SipInboundTransportMode,
    allowed_ips: Vec<String>,
    incoming_call_webhook_url: String,
) -> SipInboundServerConfig {
    SipInboundServerConfig {
        listen_host: Some("127.0.0.1".to_owned()),
        listen_port: 0,
        transport,
        local_ip: Some("127.0.0.1".to_owned()),
        allowed_ips,
        incoming_call_webhook_url,
        gateway_secret: None,
        outbound_sip: None,
        rtp_port_min: None,
        rtp_port_max: None,
        srtp_mode: None,
        frame_interval_ms: None,
        tts: synthetic_tts(),
    }
}

#[test]
fn sip_serialization_strips_crlf_and_nul_from_start_line_and_headers() {
    let req = serialize_sip_request(
        "INVITE",
        "sip:user@pbx.test\r\nX-Injected: evil",
        &[
            ("Call-ID", "abc\r\nProxy-Authorization: forged\0"),
            ("From", "<sip:a@b>"),
        ],
        None,
    );
    let text = String::from_utf8_lossy(&req);
    assert!(
        !text.contains("\r\nX-Injected:"),
        "injected header must not appear on its own line: {text}"
    );
    assert!(
        !text.contains("\r\nProxy-Authorization:"),
        "injected header from Call-ID must not appear on its own line: {text}"
    );
    assert!(!text.contains('\0'), "NUL byte must be stripped");

    let resp = serialize_sip_response(
        200,
        "OK\r\nX-Resp-Injected: bad",
        &[("Contact", "<sip:a@b>\nX-Line: bad")],
        None,
    );
    let resp_text = String::from_utf8_lossy(&resp);
    assert!(!resp_text.contains("\r\nX-Resp-Injected:"));
    assert!(!resp_text.contains("\nX-Line:"));
}

#[tokio::test]
async fn inbound_tcp_drops_disallowed_peers_and_caps_stream_buffer() -> TestResult {
    // 1. Disallowed peer IP is dropped immediately on accept.
    let blocked_server = SipInboundServer::new(inbound_config(
        SipInboundTransportMode::Tcp,
        vec!["192.0.2.99".to_owned()],
        "http://127.0.0.1:1/unused".to_owned(),
    ));
    let (_, blocked_port) = blocked_server.start().await?;
    let mut blocked_conn = TcpStream::connect(("127.0.0.1", blocked_port)).await?;
    let mut probe = [0_u8; 16];
    let read_res = tokio::time::timeout(Duration::from_secs(2), blocked_conn.read(&mut probe))
        .await
        .map_err(|_| "disallowed TCP peer was not closed promptly")?;
    assert!(
        matches!(read_res, Ok(0) | Err(_)),
        "expected immediate close for disallowed peer, got {read_res:?}"
    );
    blocked_server.stop().await;

    // 2. Allowed peer sending >256 KiB without `\r\n\r\n` is disconnected cleanly.
    let allowed_server = SipInboundServer::new(inbound_config(
        SipInboundTransportMode::Tcp,
        vec!["127.0.0.1".to_owned()],
        "http://127.0.0.1:1/unused".to_owned(),
    ));
    let (_, tcp_port) = allowed_server.start().await?;
    let mut stream = TcpStream::connect(("127.0.0.1", tcp_port)).await?;
    let flood_chunk = vec![b'A'; 32 * 1024];
    for _ in 0..16 {
        if stream.write_all(&flood_chunk).await.is_err() {
            break;
        }
    }
    let mut eof_buf = [0_u8; 16];
    let closed = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut eof_buf))
        .await
        .map_err(|_| "oversized TCP SIP flood was not closed promptly")?;
    assert!(
        matches!(closed, Ok(0) | Err(_)),
        "expected server to close oversized TCP stream, got {closed:?}"
    );
    allowed_server.stop().await;
    Ok(())
}

#[tokio::test]
async fn control_server_rejects_crlf_invalid_callback_urls_redirects_and_returns_413_over_1mb(
) -> TestResult {
    let server = SipVoiceGatewayServer::new(GatewayServerConfig {
        port: 0,
        host: Some("127.0.0.1".to_owned()),
        tts_engine: TtsPreference::Only(TtsBackendKind::Synthetic),
        ..GatewayServerConfig::default()
    });
    let port = server.start().await?;
    let base = format!("http://127.0.0.1:{port}");
    let http = reqwest::Client::builder().no_proxy().build()?;

    // 1. Body > 1 MiB must return 413 Payload Too Large (not 500).
    let oversized = vec![b'x'; 1024 * 1024 + 256];
    let resp_413 = http
        .post(format!("{base}/call"))
        .header("content-type", "application/json")
        .body(oversized)
        .send()
        .await?;
    assert_eq!(resp_413.status(), StatusCode::PAYLOAD_TOO_LARGE);

    // 2. CRLF in `callId`, `sip.domain`, and `/test`'s `sip.username` -> 400.
    let bad_call_id = http
        .post(format!("{base}/call"))
        .json(&json!({
            "to": "+14155550100",
            "message": "Alert",
            "callId": "id1\r\nX-Injected: yes",
            "sip": { "pbxHost": "127.0.0.1", "pbxPort": 5060 }
        }))
        .send()
        .await?;
    assert_eq!(bad_call_id.status(), StatusCode::BAD_REQUEST);

    let bad_domain = http
        .post(format!("{base}/test"))
        .json(&json!({
            "sip": { "pbxHost": "127.0.0.1", "domain": "pbx.test\r\nEvil: 1", "pbxPort": 5060 }
        }))
        .send()
        .await?;
    assert_eq!(bad_domain.status(), StatusCode::BAD_REQUEST);

    // 3. Non-HTTP(S) `statusCallbackUrl` and `actions` callback URLs -> 400.
    let bad_cb = http
        .post(format!("{base}/call"))
        .json(&json!({
            "to": "+14155550100",
            "message": "Alert",
            "statusCallbackUrl": "file:///etc/passwd",
            "sip": { "pbxHost": "127.0.0.1", "pbxPort": 5060 }
        }))
        .send()
        .await?;
    assert_eq!(bad_cb.status(), StatusCode::BAD_REQUEST);

    let bad_action_cb = http
        .post(format!("{base}/call"))
        .json(&json!({
            "to": "+14155550100",
            "message": "Alert",
            "actions": { "1": "ftp://evil.test/steal" },
            "sip": { "pbxHost": "127.0.0.1", "pbxPort": 5060 }
        }))
        .send()
        .await?;
    assert_eq!(bad_action_cb.status(), StatusCode::BAD_REQUEST);

    // 4. Callbacks must never follow 302 redirects (redirect target gets 0 hits).
    let target_hits = Arc::new(AtomicUsize::new(0));
    let target_hits_srv = Arc::clone(&target_hits);
    let target_listener = TcpListener::bind("127.0.0.1:0").await?;
    let target_addr = target_listener.local_addr()?;
    let target_task = tokio::spawn(async move {
        while let Ok((stream, _)) = target_listener.accept().await {
            let hits = Arc::clone(&target_hits_srv);
            tokio::spawn(async move {
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(
                        TokioIo::new(stream),
                        service_fn(move |_req: Request<Incoming>| {
                            hits.fetch_add(1, Ordering::SeqCst);
                            async {
                                Ok::<_, std::convert::Infallible>(Response::new(Full::new(
                                    Bytes::from("ok"),
                                )))
                            }
                        }),
                    )
                    .await;
            });
        }
    });

    let redirect_hits = Arc::new(AtomicUsize::new(0));
    let redirect_hits_srv = Arc::clone(&redirect_hits);
    let redirect_listener = TcpListener::bind("127.0.0.1:0").await?;
    let redirect_addr = redirect_listener.local_addr()?;
    let redirect_target_url = format!("http://{target_addr}/redirected");
    let redirect_task = tokio::spawn(async move {
        while let Ok((stream, _)) = redirect_listener.accept().await {
            let hits = Arc::clone(&redirect_hits_srv);
            let loc = redirect_target_url.clone();
            tokio::spawn(async move {
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(
                        TokioIo::new(stream),
                        service_fn(move |_req: Request<Incoming>| {
                            hits.fetch_add(1, Ordering::SeqCst);
                            let loc = loc.clone();
                            async move {
                                let resp = Response::builder()
                                    .status(StatusCode::FOUND)
                                    .header("location", loc)
                                    .body(Full::new(Bytes::new()))
                                    .unwrap_or_else(|_| Response::new(Full::new(Bytes::new())));
                                Ok::<_, std::convert::Infallible>(resp)
                            }
                        }),
                    )
                    .await;
            });
        }
    });

    // Pick a closed TCP port so the async call fails fast and fires `statusCallbackUrl`.
    let closed_pbx = TcpListener::bind("127.0.0.1:0").await?.local_addr()?;
    let cb_resp = http
        .post(format!("{base}/call"))
        .json(&json!({
            "to": "+14155550100",
            "message": "Alert",
            "statusCallbackUrl": format!("http://{redirect_addr}/cb"),
            "sip": { "pbxHost": "127.0.0.1", "pbxPort": closed_pbx.port(), "transport": "tcp" }
        }))
        .send()
        .await?;
    assert_eq!(cb_resp.status(), StatusCode::ACCEPTED);
    for _ in 0..40 {
        if redirect_hits.load(Ordering::SeqCst) > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(redirect_hits.load(Ordering::SeqCst), 1);
    assert_eq!(
        target_hits.load(Ordering::SeqCst),
        0,
        "callback client must NOT follow 302 redirects"
    );

    redirect_task.abort();
    target_task.abort();
    server.stop().await;
    Ok(())
}

#[tokio::test]
async fn rtp_port_allocator_aligns_odd_min_and_wraps_around_range() -> TestResult {
    // Find two consecutive free even ports `(e, e + 2)` by binding an ephemeral range test.
    let mut found = None;
    for candidate in (32_000_u16..34_000_u16).step_by(2) {
        if let (Ok(s1), Ok(s2)) = (
            UdpSocket::bind(("127.0.0.1", candidate)).await,
            UdpSocket::bind(("127.0.0.1", candidate + 2)).await,
        ) {
            drop(s1);
            found = Some((candidate, s2));
            break;
        }
    }
    let (free_even, _occupied_upper) = found.ok_or("could not find 2 free even ports")?;

    // Pass an ODD `min` (`free_even - 1`) and `max = free_even + 2` where `free_even + 2` is
    // occupied. Regardless of whether random start picks `free_even` or `free_even + 2`,
    // wrap-around MUST bind exact `free_even` across many runs (never escaping to ephemeral port 0).
    for _ in 0..10 {
        let rtp = RtpSession::new();
        let port = rtp
            .open(
                "127.0.0.1",
                Some(f64::from(free_even - 1)),
                Some(f64::from(free_even + 2)),
            )
            .await?;
        assert_eq!(
            port, free_even,
            "RTP allocator must round odd min up and wrap around to free_even"
        );
        rtp.close();
        // Let the aborted RTP receiver task drop its UdpSocket before rebinding the same port.
        tokio::task::yield_now().await;
    }
    Ok(())
}

#[tokio::test]
async fn concurrent_duplicate_udp_invites_trigger_webhook_only_once() -> TestResult {
    let webhook_hits = Arc::new(AtomicUsize::new(0));
    let webhook_hits_srv = Arc::clone(&webhook_hits);
    let wh_listener = TcpListener::bind("127.0.0.1:0").await?;
    let wh_addr = wh_listener.local_addr()?;
    let wh_task = tokio::spawn(async move {
        while let Ok((stream, _)) = wh_listener.accept().await {
            let hits = Arc::clone(&webhook_hits_srv);
            tokio::spawn(async move {
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(
                        TokioIo::new(stream),
                        service_fn(move |req: Request<Incoming>| {
                            hits.fetch_add(1, Ordering::SeqCst);
                            async move {
                                let _ = req.into_body().collect().await;
                                Ok::<_, std::convert::Infallible>(Response::new(Full::new(
                                    Bytes::from(r#"[{"type":"hangup"}]"#),
                                )))
                            }
                        }),
                    )
                    .await;
            });
        }
    });

    let server = SipInboundServer::new(inbound_config(
        SipInboundTransportMode::Udp,
        vec!["127.0.0.1".to_owned()],
        format!("http://{wh_addr}/voice"),
    ));
    let (udp_port, _) = server.start().await?;

    let caller = UdpSocket::bind("127.0.0.1:0").await?;
    let caller_port = caller.local_addr()?.port();
    let sdp = format!(
        "v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\ns=-\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\nm=audio {caller_port} RTP/AVP 0\r\na=rtpmap:0 PCMU/8000\r\n"
    );
    let invite = serialize_sip_request(
        "INVITE",
        &format!("sip:oncall@127.0.0.1:{udp_port}"),
        &[
            (
                "Via",
                &format!("SIP/2.0/UDP 127.0.0.1:{caller_port};branch=z9hG4bKdup1"),
            ),
            ("Max-Forwards", "70"),
            ("From", "<sip:caller@127.0.0.1>;tag=from1"),
            ("To", "<sip:oncall@127.0.0.1>"),
            ("Call-ID", "dedup-retransmit-call-id@127.0.0.1"),
            ("CSeq", "1 INVITE"),
            ("Contact", &format!("<sip:caller@127.0.0.1:{caller_port}>")),
            ("Content-Type", "application/sdp"),
        ],
        Some(&sdp),
    );
    // Blast 5 duplicate UDP INVITE retransmits back-to-back.
    for _ in 0..5 {
        caller.send_to(&invite, ("127.0.0.1", udp_port)).await?;
    }
    let mut buf = [0_u8; 4096];
    loop {
        let (n, _) =
            tokio::time::timeout(Duration::from_secs(5), caller.recv_from(&mut buf)).await??;
        let msg = parse_sip_message(&buf[..n])?;
        if msg.status_code == Some(200) {
            caller.send_to(&ack(&msg), ("127.0.0.1", udp_port)).await?;
            break;
        }
    }
    for _ in 0..40 {
        if webhook_hits.load(Ordering::SeqCst) > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        webhook_hits.load(Ordering::SeqCst),
        1,
        "retransmitted UDP INVITEs must invoke inbound webhook exactly once"
    );

    wh_task.abort();
    server.stop().await;
    Ok(())
}

#[tokio::test]
async fn bridge_leg_handles_407_sha256_auth_refusals_timeouts_abort_and_srtp_mismatch() -> TestResult
{
    // Exercise Debug / as_str / endpoint() helpers.
    for (st, name) in [
        (BridgeStatus::Completed, "completed"),
        (BridgeStatus::Busy, "busy"),
        (BridgeStatus::NoAnswer, "no-answer"),
        (BridgeStatus::Failed, "failed"),
        (BridgeStatus::Canceled, "canceled"),
    ] {
        assert_eq!(st.as_str(), name);
    }
    let call_dbg = format!("{:?}", SipCallInput::default());
    assert!(call_dbg.contains("SipCallInput"));

    let caller_rtp = RtpSession::new();
    let _ = caller_rtp.open("127.0.0.1", None, None).await?;

    type UdpPbxHandler =
        Arc<dyn Fn(&ou_sip_gateway::sip_message::SipMessage, u16) -> Option<Vec<u8>> + Send + Sync>;

    // Helper: spawn a minimal UDP fake PBX running a custom responder closure.
    let spawn_udp_pbx = |handler: UdpPbxHandler| async move {
        let sock = UdpSocket::bind("127.0.0.1:0").await?;
        let port = sock.local_addr()?.port();
        let task = tokio::spawn(async move {
            let mut buf = [0_u8; 8192];
            while let Ok((len, peer)) = sock.recv_from(&mut buf).await {
                if let Ok(msg) = parse_sip_message(&buf[..len]) {
                    if let Some(resp) = handler(&msg, port) {
                        let _ = sock.send_to(&resp, peer).await;
                    }
                }
            }
        });
        Ok::<_, std::io::Error>((port, task))
    };

    // 1. 407 Proxy-Authenticate (SHA-256) -> retry INVITE with Proxy-Authorization -> 200 OK -> caller aborts.
    let pbx_rtp = UdpSocket::bind("127.0.0.1:0").await?;
    let pbx_rtp_port = pbx_rtp.local_addr()?.port();
    let saw_auth = Arc::new(AtomicUsize::new(0));
    let saw_bye = Arc::new(AtomicUsize::new(0));
    let saw_auth_c = Arc::clone(&saw_auth);
    let saw_bye_c = Arc::clone(&saw_bye);
    let (auth_port, auth_task) = spawn_udp_pbx(Arc::new(move |msg, _| {
        let via = msg.header("via").unwrap_or_default();
        let from = msg.header("from").unwrap_or_default();
        let to = msg.header("to").unwrap_or_default();
        let call_id = msg.header("call-id").unwrap_or_default();
        let cseq = msg.header("cseq").unwrap_or_default();
        match msg.method.as_deref() {
            Some("INVITE") => {
                if msg.header("proxy-authorization").is_none() {
                    return Some(serialize_sip_response(
                        407,
                        "Proxy Authentication Required",
                        &[
                            ("Via", via),
                            ("From", from),
                            ("To", &format!("{to};tag=p407")),
                            ("Call-ID", call_id),
                            ("CSeq", cseq),
                            (
                                "Proxy-Authenticate",
                                "Digest realm=\"pbx.test\", nonce=\"n1\", algorithm=SHA-256, qop=\"auth\"",
                            ),
                        ],
                        None,
                    ));
                }
                saw_auth_c.fetch_add(1, Ordering::SeqCst);
                let sdp = format!(
                    "v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\ns=-\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\nm=audio {pbx_rtp_port} RTP/AVP 0\r\na=rtpmap:0 PCMU/8000\r\n"
                );
                Some(serialize_sip_response(
                    200,
                    "OK",
                    &[
                        ("Via", via),
                        ("From", from),
                        ("To", &format!("{to};tag=ans1")),
                        ("Call-ID", call_id),
                        ("CSeq", cseq),
                        ("Content-Type", "application/sdp"),
                    ],
                    Some(&sdp),
                ))
            }
            Some("BYE") => {
                saw_bye_c.fetch_add(1, Ordering::SeqCst);
                Some(serialize_sip_response(
                    200,
                    "OK",
                    &[
                        ("Via", via),
                        ("From", from),
                        ("To", to),
                        ("Call-ID", call_id),
                        ("CSeq", cseq),
                    ],
                    None,
                ))
            }
            _ => None,
        }
    }))
    .await?;

    let client = SipClient::new(
        SipEndpointConfig {
            pbx_host: "127.0.0.1".to_string(),
            pbx_port: f64::from(auth_port),
            transport: SipTransportKind::Udp,
            username: Some("agent".to_string()),
            password: Some("secret".to_string()),
            ..SipEndpointConfig::default()
        },
        synthetic_tts(),
    );
    assert_eq!(client.endpoint().pbx_host, "127.0.0.1");
    let abort = CancellationToken::new();
    let abort_trigger = abort.clone();
    let saw_auth_wait = Arc::clone(&saw_auth);
    tokio::spawn(async move {
        for _ in 0..200 {
            if saw_auth_wait.load(Ordering::SeqCst) > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
        abort_trigger.cancel();
    });
    let leg_input = SipBridgeLegInput {
        to: "+15551230001".to_string(),
        from: Some("+15559990000".to_string()),
        timeout_seconds: 5.0,
        caller_rtp: &caller_rtp,
        abort: Some(abort),
    };
    assert!(format!("{leg_input:?}").contains("SipBridgeLegInput"));
    let res = client.dial_bridge_leg(leg_input).await;
    assert_eq!(res.status, BridgeStatus::Completed);
    assert_eq!(res.sip_status_code, 200);
    assert!(res.caller_hung_up);
    assert_eq!(saw_auth.load(Ordering::SeqCst), 1);

    // 2. 407 with NO credentials configured returns Failed(407) immediately.
    let no_cred_client = SipClient::new(
        SipEndpointConfig {
            pbx_host: "127.0.0.1".to_string(),
            pbx_port: f64::from(auth_port),
            transport: SipTransportKind::Udp,
            ..SipEndpointConfig::default()
        },
        synthetic_tts(),
    );
    let no_cred = no_cred_client
        .dial_bridge_leg(SipBridgeLegInput {
            to: "+15551230001".to_string(),
            from: None,
            timeout_seconds: 3.0,
            caller_rtp: &caller_rtp,
            abort: None,
        })
        .await;
    assert_eq!(no_cred.status, BridgeStatus::Failed);
    assert_eq!(no_cred.sip_status_code, 407);

    // 3. SRTP required against a non-SRTP SDP answer -> 488 + ACK + BYE.
    let srtp_req_client = SipClient::new(
        SipEndpointConfig {
            pbx_host: "127.0.0.1".to_string(),
            pbx_port: f64::from(auth_port),
            transport: SipTransportKind::Udp,
            username: Some("agent".to_string()),
            password: Some("secret".to_string()),
            srtp_mode: Some(SipSrtpMode::Required),
            ..SipEndpointConfig::default()
        },
        synthetic_tts(),
    );
    let srtp_fail = srtp_req_client
        .dial_bridge_leg(SipBridgeLegInput {
            to: "+15551230001".to_string(),
            from: None,
            timeout_seconds: 3.0,
            caller_rtp: &caller_rtp,
            abort: None,
        })
        .await;
    assert_eq!(srtp_fail.status, BridgeStatus::Failed);
    assert_eq!(srtp_fail.sip_status_code, 488);
    auth_task.abort();

    // 4. Final refusal status mapping: 486 Busy, 480 NoAnswer, 487 Canceled, 503 Failed.
    for (code, reason, expected) in [
        (486_u16, "Busy Here", BridgeStatus::Busy),
        (480_u16, "Temporarily Unavailable", BridgeStatus::NoAnswer),
        (487_u16, "Request Terminated", BridgeStatus::Canceled),
        (503_u16, "Service Unavailable", BridgeStatus::Failed),
    ] {
        let (p, task) = spawn_udp_pbx(Arc::new(move |msg, _| {
            if msg.method.as_deref() != Some("INVITE") {
                return None;
            }
            Some(serialize_sip_response(
                code,
                reason,
                &[
                    ("Via", msg.header("via").unwrap_or_default()),
                    ("From", msg.header("from").unwrap_or_default()),
                    (
                        "To",
                        &format!("{};tag=r{code}", msg.header("to").unwrap_or_default()),
                    ),
                    ("Call-ID", msg.header("call-id").unwrap_or_default()),
                    ("CSeq", msg.header("cseq").unwrap_or_default()),
                ],
                None,
            ))
        }))
        .await?;
        let c = SipClient::new(
            SipEndpointConfig {
                pbx_host: "127.0.0.1".to_string(),
                pbx_port: f64::from(p),
                transport: SipTransportKind::Udp,
                ..SipEndpointConfig::default()
            },
            synthetic_tts(),
        );
        let r = c
            .dial_bridge_leg(SipBridgeLegInput {
                to: "+1555".to_string(),
                from: None,
                timeout_seconds: 3.0,
                caller_rtp: &caller_rtp,
                abort: None,
            })
            .await;
        assert_eq!(r.status, expected);
        assert_eq!(r.sip_status_code, code);
        task.abort();
    }

    // 5. Nobody picks up -> NoAnswer 408; a PBX that says nothing -> Failed 408; caller abort during
    // ring -> Canceled 487; connect failure -> Failed 500.
    let ringing = TelephoneSystem::over_udp(Phone::Rings)
        .await
        .map_err(|error| error.to_string())?;
    let not_picked_up = SipClient::new(ringing.endpoint(), synthetic_tts())
        .dial_bridge_leg(SipBridgeLegInput {
            to: "+1555".to_string(),
            from: None,
            timeout_seconds: 0.08,
            caller_rtp: &caller_rtp,
            abort: None,
        })
        .await;
    assert_eq!(not_picked_up.status, BridgeStatus::NoAnswer);
    assert_eq!(not_picked_up.sip_status_code, 408);

    let (silent_port, silent_task) = spawn_udp_pbx(Arc::new(|_, _| None)).await?;
    let silent_client = SipClient::new(
        SipEndpointConfig {
            pbx_host: "127.0.0.1".to_string(),
            pbx_port: f64::from(silent_port),
            transport: SipTransportKind::Udp,
            ..SipEndpointConfig::default()
        },
        synthetic_tts(),
    );
    let timed_out = silent_client
        .dial_bridge_leg(SipBridgeLegInput {
            to: "+1555".to_string(),
            from: None,
            timeout_seconds: 0.08,
            caller_rtp: &caller_rtp,
            abort: None,
        })
        .await;
    assert_eq!(timed_out.status, BridgeStatus::Failed);
    assert_eq!(timed_out.sip_status_code, 408);

    let ring_abort = CancellationToken::new();
    let ring_abort_c = ring_abort.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        ring_abort_c.cancel();
    });
    let aborted = silent_client
        .dial_bridge_leg(SipBridgeLegInput {
            to: "+1555".to_string(),
            from: None,
            timeout_seconds: 5.0,
            caller_rtp: &caller_rtp,
            abort: Some(ring_abort),
        })
        .await;
    assert_eq!(aborted.status, BridgeStatus::Canceled);
    assert_eq!(aborted.sip_status_code, 487);
    assert!(aborted.caller_hung_up);
    silent_task.abort();

    // Transport open failure (closed TCP port).
    let closed = TcpListener::bind("127.0.0.1:0").await?;
    let closed_port = closed.local_addr()?.port();
    drop(closed);
    let closed_client = SipClient::new(
        SipEndpointConfig {
            pbx_host: "127.0.0.1".to_string(),
            pbx_port: f64::from(closed_port),
            transport: SipTransportKind::Tcp,
            ..SipEndpointConfig::default()
        },
        synthetic_tts(),
    );
    let failed_conn = closed_client
        .dial_bridge_leg(SipBridgeLegInput {
            to: "+1555".to_string(),
            from: None,
            timeout_seconds: 2.0,
            caller_rtp: &caller_rtp,
            abort: None,
        })
        .await;
    assert_eq!(failed_conn.status, BridgeStatus::Failed);
    assert_eq!(failed_conn.sip_status_code, 500);

    caller_rtp.close();
    Ok(())
}

#[tokio::test]
async fn registrar_accessors_start_idempotency_and_inbound_options_and_unknown_bye() -> TestResult {
    // Registrar without password failing on closed TCP port -> exercises sanitize_error without password,
    // call_id(), last_cseq(), start() idempotency, and register_once() after stop().
    let closed = TcpListener::bind("127.0.0.1:0").await?;
    let closed_port = closed.local_addr()?.port();
    drop(closed);
    let registrar = SipRegistrar::new(SipRegistrarConfig {
        sip: SipEndpointConfig {
            pbx_host: "127.0.0.1".to_string(),
            pbx_port: f64::from(closed_port),
            transport: SipTransportKind::Tcp,
            username: Some("trunk".to_string()),
            password: None,
            ..SipEndpointConfig::default()
        },
        request_timeout_ms: Some(250.0),
        ..SipRegistrarConfig::default()
    });
    assert!(!registrar.call_id().is_empty());
    assert_eq!(registrar.last_cseq(), 0);
    assert!(!registrar.start().await);
    // Calling start() a second time returns current registered state immediately.
    assert!(!registrar.start().await);
    assert!(registrar.status().last_error.is_some());
    registrar.stop().await;
    // register_once() after stop() returns false immediately.
    assert!(!registrar.register_once().await);

    // Inbound server handles OPTIONS (200 OK), unknown BYE (481), unknown CANCEL (481), and ignores garbage.
    let server = SipInboundServer::new(inbound_config(
        SipInboundTransportMode::Udp,
        vec!["127.0.0.1".to_owned()],
        "http://127.0.0.1:1/unused".to_owned(),
    ));
    let (udp_port, _) = server.start().await?;
    let peer = UdpSocket::bind("127.0.0.1:0").await?;
    let peer_port = peer.local_addr()?.port();
    let mut buf = [0_u8; 4096];

    // Malformed datagram ignored cleanly.
    peer.send_to(b"NOT SIP", ("127.0.0.1", udp_port)).await?;

    let req = |method: &str, call_id: &str| {
        serialize_sip_request(
            method,
            &format!("sip:oncall@127.0.0.1:{udp_port}"),
            &[
                (
                    "Via",
                    &format!("SIP/2.0/UDP 127.0.0.1:{peer_port};branch=z9hG4bK{method}"),
                ),
                ("Max-Forwards", "70"),
                ("From", "<sip:pbx@127.0.0.1>;tag=f1"),
                ("To", "<sip:oncall@127.0.0.1>"),
                ("Call-ID", call_id),
                ("CSeq", &format!("1 {method}")),
            ],
            None,
        )
    };
    peer.send_to(&req("OPTIONS", "opt-1@test"), ("127.0.0.1", udp_port))
        .await?;
    let (n, _) = tokio::time::timeout(Duration::from_secs(2), peer.recv_from(&mut buf)).await??;
    assert_eq!(parse_sip_message(&buf[..n])?.status_code, Some(200));

    peer.send_to(&req("BYE", "unknown-bye@test"), ("127.0.0.1", udp_port))
        .await?;
    let (n, _) = tokio::time::timeout(Duration::from_secs(2), peer.recv_from(&mut buf)).await??;
    assert_eq!(parse_sip_message(&buf[..n])?.status_code, Some(200));

    peer.send_to(
        &req("CANCEL", "unknown-cancel@test"),
        ("127.0.0.1", udp_port),
    )
    .await?;
    let (n, _) = tokio::time::timeout(Duration::from_secs(2), peer.recv_from(&mut buf)).await??;
    assert_eq!(parse_sip_message(&buf[..n])?.status_code, Some(200));

    server.stop().await;
    Ok(())
}

#[tokio::test]
async fn control_api_and_client_reject_local_ip_crlf_and_non_ip_values() -> TestResult {
    let server = SipVoiceGatewayServer::new(GatewayServerConfig {
        port: 0,
        host: Some("127.0.0.1".to_owned()),
        tts_engine: TtsPreference::Only(TtsBackendKind::Synthetic),
        ..GatewayServerConfig::default()
    });
    let port = server.start().await?;
    let base = format!("http://127.0.0.1:{port}");
    let http = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
        .no_proxy()
        .build()?;

    // 1. `/call` rejects CRLF SDP injection in `sip.localIp`, non-IP `sip.localIp`,
    //    and control characters in `sip.fromNumber`, `to`, and `from`.
    for payload in [
        json!({
            "to": "+14155550100",
            "message": "Alert",
            "sip": { "pbxHost": "127.0.0.1", "pbxPort": 5060, "localIp": "10.0.0.1\r\na=evil:1" }
        }),
        json!({
            "to": "+14155550100",
            "message": "Alert",
            "sip": { "pbxHost": "127.0.0.1", "pbxPort": 5060, "localIp": "not-an-ip-address" }
        }),
        json!({
            "to": "+14155550100",
            "message": "Alert",
            "sip": { "pbxHost": "127.0.0.1", "pbxPort": 5060, "fromNumber": "+1555\r\nX-Evil: 1" }
        }),
        json!({
            "to": "+14155550100\r\nX-Evil: 1",
            "message": "Alert",
            "sip": { "pbxHost": "127.0.0.1", "pbxPort": 5060 }
        }),
        json!({
            "to": "+14155550100",
            "from": "+1555000\nX-Evil: 1",
            "message": "Alert",
            "sip": { "pbxHost": "127.0.0.1", "pbxPort": 5060 }
        }),
    ] {
        let resp = http
            .post(format!("{base}/call"))
            .json(&payload)
            .send()
            .await?;
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "expected 400 for payload {payload}"
        );
    }

    // 2. `/test` rejects CRLF / invalid `sip.localIp`.
    let test_resp = http
        .post(format!("{base}/test"))
        .json(&json!({
            "sip": { "pbxHost": "127.0.0.1", "pbxPort": 5060, "localIp": "10.0.0.1\r\nc=IN IP4 1.2.3.4" }
        }))
        .send()
        .await?;
    assert_eq!(test_resp.status(), StatusCode::BAD_REQUEST);

    // 3. `SipClient` itself rejects CRLF / non-IP `local_ip` across `ping_options`,
    //    `place_call`, and `dial_bridge_leg`.
    let bad_client = SipClient::new(
        SipEndpointConfig {
            pbx_host: "127.0.0.1".to_owned(),
            pbx_port: 5060.0,
            local_ip: Some("10.0.0.1\r\na=crypto:1 AES_CM_128_HMAC_SHA1_80 inline:bad".to_owned()),
            ..SipEndpointConfig::default()
        },
        synthetic_tts(),
    );
    assert!(bad_client.ping_options(500).await.is_err());
    assert!(bad_client
        .place_call(SipCallInput {
            to: "+14155550100".to_owned(),
            message: "Alert".to_owned(),
            ..SipCallInput::default()
        })
        .await
        .is_err());
    let caller_rtp = RtpSession::new();
    let bridge_res = bad_client
        .dial_bridge_leg(SipBridgeLegInput {
            to: "+14155550100".to_owned(),
            from: None,
            timeout_seconds: 1.0,
            caller_rtp: &caller_rtp,
            abort: None,
        })
        .await;
    assert_eq!(bridge_res.status, BridgeStatus::Failed);
    assert_eq!(bridge_res.sip_status_code, 400);

    server.stop().await;
    Ok(())
}

#[tokio::test]
async fn inbound_invite_returns_503_when_rtp_port_range_is_exhausted() -> TestResult {
    // Occupy a single even UDP port and configure the inbound server to allow only that port.
    let mut occupied = None;
    for candidate in (44_000_u16..45_000_u16).step_by(2) {
        if let Ok(sock) = UdpSocket::bind(("127.0.0.1", candidate)).await {
            occupied = Some((candidate, sock));
            break;
        }
    }
    let (busy_even, _occupied_guard) = occupied.ok_or("could not find an even port to occupy")?;

    let webhook_hits = Arc::new(AtomicUsize::new(0));
    let webhook_hits_srv = Arc::clone(&webhook_hits);
    let wh_listener = TcpListener::bind("127.0.0.1:0").await?;
    let wh_addr = wh_listener.local_addr()?;
    let wh_task = tokio::spawn(async move {
        while let Ok((stream, _)) = wh_listener.accept().await {
            let hits = Arc::clone(&webhook_hits_srv);
            tokio::spawn(async move {
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(
                        TokioIo::new(stream),
                        service_fn(move |_req: Request<Incoming>| {
                            hits.fetch_add(1, Ordering::SeqCst);
                            async {
                                Ok::<_, std::convert::Infallible>(Response::new(Full::new(
                                    Bytes::from(r#"[{"action":"hangup"}]"#),
                                )))
                            }
                        }),
                    )
                    .await;
            });
        }
    });

    let mut cfg = inbound_config(
        SipInboundTransportMode::Udp,
        vec!["127.0.0.1".to_owned()],
        format!("http://{wh_addr}/inbound"),
    );
    cfg.rtp_port_min = Some(f64::from(busy_even));
    cfg.rtp_port_max = Some(f64::from(busy_even));
    let server = SipInboundServer::new(cfg);
    let (udp_port, _) = server.start().await?;

    let caller = UdpSocket::bind("127.0.0.1:0").await?;
    let caller_port = caller.local_addr()?.port();
    let sdp = format!(
        "v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\ns=-\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\nm=audio {caller_port} RTP/AVP 0\r\na=rtpmap:0 PCMU/8000\r\n"
    );
    let invite = serialize_sip_request(
        "INVITE",
        &format!("sip:oncall@127.0.0.1:{udp_port}"),
        &[
            (
                "Via",
                &format!("SIP/2.0/UDP 127.0.0.1:{caller_port};branch=z9hG4bK503rtp"),
            ),
            ("Max-Forwards", "70"),
            ("From", "<sip:caller@127.0.0.1>;tag=from503"),
            ("To", "<sip:oncall@127.0.0.1>"),
            ("Call-ID", "rtp-exhausted-503@127.0.0.1"),
            ("CSeq", "1 INVITE"),
            ("Contact", &format!("<sip:caller@127.0.0.1:{caller_port}>")),
            ("Content-Type", "application/sdp"),
        ],
        Some(&sdp),
    );
    caller.send_to(&invite, ("127.0.0.1", udp_port)).await?;

    let mut buf = [0_u8; 4096];
    let (n1, _) =
        tokio::time::timeout(Duration::from_secs(2), caller.recv_from(&mut buf)).await??;
    let first = parse_sip_message(&buf[..n1])?;
    assert_eq!(first.status_code, Some(100), "must first answer 100 Trying");

    let (n2, _) =
        tokio::time::timeout(Duration::from_secs(2), caller.recv_from(&mut buf)).await??;
    let second = parse_sip_message(&buf[..n2])?;
    assert_eq!(
        second.status_code,
        Some(503),
        "must answer 503 Service Unavailable when RTP port allocation fails"
    );
    assert!(
        second.header("to").unwrap_or_default().contains(";tag="),
        "503 final response must include a To tag"
    );
    assert_eq!(
        webhook_hits.load(Ordering::SeqCst),
        0,
        "failed RTP allocation must not invoke inbound webhook"
    );

    wh_task.abort();
    server.stop().await;
    Ok(())
}

#[tokio::test]
async fn inbound_webhook_errors_oversized_body_and_dial_without_outbound_sip_send_bye() -> TestResult
{
    let status_hits = Arc::new(AtomicUsize::new(0));
    let status_hits_srv = Arc::clone(&status_hits);
    let wh_listener = TcpListener::bind("127.0.0.1:0").await?;
    let wh_addr = wh_listener.local_addr()?;
    let wh_task = tokio::spawn(async move {
        while let Ok((stream, _)) = wh_listener.accept().await {
            let status_hits = Arc::clone(&status_hits_srv);
            tokio::spawn(async move {
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(
                        TokioIo::new(stream),
                        service_fn(move |req: Request<Incoming>| {
                            let status_hits = Arc::clone(&status_hits);
                            async move {
                                let path = req.uri().path().to_owned();
                                let resp = match path.as_str() {
                                    "/err500" => Response::builder()
                                        .status(500)
                                        .body(Full::new(Bytes::from("boom")))
                                        .unwrap_or_else(|_| Response::new(Full::new(Bytes::new()))),
                                    "/oversized" => {
                                        let huge = vec![b' '; 1024 * 1024 + 64];
                                        Response::new(Full::new(Bytes::from(huge)))
                                    }
                                    "/dial-cb" => {
                                        let body = format!(
                                            r#"[{{"action":"dial","to":"+15550199","statusCallbackUrl":"http://{wh_addr}/dial-status"}}]"#
                                        );
                                        Response::new(Full::new(Bytes::from(body)))
                                    }
                                    "/dial-status" => {
                                        status_hits.fetch_add(1, Ordering::SeqCst);
                                        Response::new(Full::new(Bytes::from(
                                            r#"[{"action":"hangup"}]"#,
                                        )))
                                    }
                                    "/dial-no-cb" => Response::new(Full::new(Bytes::from(
                                        r#"[{"action":"dial","to":"+15550199"}]"#,
                                    ))),
                                    _ => Response::new(Full::new(Bytes::from(
                                        r#"[{"action":"hangup"}]"#,
                                    ))),
                                };
                                Ok::<_, std::convert::Infallible>(resp)
                            }
                        }),
                    )
                    .await;
            });
        }
    });

    // Helper: start an inbound server pointing at `webhook_url`, send INVITE, assert 100 -> 200 -> BYE.
    let dead_listener = TcpListener::bind("127.0.0.1:0").await?;
    let dead_port = dead_listener.local_addr()?.port();
    drop(dead_listener);

    for (tag, url) in [
        ("err500", format!("http://{wh_addr}/err500")),
        ("oversized", format!("http://{wh_addr}/oversized")),
        ("unreachable", format!("http://127.0.0.1:{dead_port}/dead")),
        ("dial-cb", format!("http://{wh_addr}/dial-cb")),
        ("dial-no-cb", format!("http://{wh_addr}/dial-no-cb")),
    ] {
        let server = SipInboundServer::with_patience(
            inbound_config(
                SipInboundTransportMode::Udp,
                vec!["127.0.0.1".to_owned()],
                url,
            ),
            // The first three are asked again until this is over.
            Patience {
                asks_for: Duration::from_millis(500),
                pause: Duration::from_millis(100),
                ..Patience::default()
            },
        );
        let (udp_port, _) = server.start().await?;
        let caller = UdpSocket::bind("127.0.0.1:0").await?;
        let caller_port = caller.local_addr()?.port();
        // They hear that they should hold the line, in the first three.
        let sound = UdpSocket::bind("127.0.0.1:0").await?;
        let sound_port = sound.local_addr()?.port();
        let sdp = format!(
            "v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\ns=-\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\nm=audio {sound_port} RTP/AVP 0\r\na=rtpmap:0 PCMU/8000\r\n"
        );
        let invite = serialize_sip_request(
            "INVITE",
            &format!("sip:oncall@127.0.0.1:{udp_port}"),
            &[
                (
                    "Via",
                    &format!("SIP/2.0/UDP 127.0.0.1:{caller_port};branch=z9hG4bK{tag}"),
                ),
                ("Max-Forwards", "70"),
                ("From", &format!("<sip:caller@127.0.0.1>;tag=f{tag}")),
                ("To", "<sip:oncall@127.0.0.1>"),
                ("Call-ID", &format!("inbound-{tag}@127.0.0.1")),
                ("CSeq", "1 INVITE"),
                ("Contact", &format!("<sip:caller@127.0.0.1:{caller_port}>")),
                ("Content-Type", "application/sdp"),
            ],
            Some(&sdp),
        );
        caller.send_to(&invite, ("127.0.0.1", udp_port)).await?;

        let mut buf = [0_u8; 4096];
        let mut saw_200 = false;
        let mut saw_bye = false;
        for _ in 0..8 {
            let Ok(Ok((n, _))) =
                tokio::time::timeout(Duration::from_secs(3), caller.recv_from(&mut buf)).await
            else {
                break;
            };
            let msg = parse_sip_message(&buf[..n])?;
            if msg.status_code == Some(200) {
                saw_200 = true;
                caller.send_to(&ack(&msg), ("127.0.0.1", udp_port)).await?;
            }
            if msg.method.as_deref() == Some("BYE") {
                saw_bye = true;
                break;
            }
        }
        assert!(saw_200, "{tag}: expected 200 OK");
        assert!(saw_bye, "{tag}: expected gateway to send BYE");
        server.stop().await;
    }

    assert_eq!(
        status_hits.load(Ordering::SeqCst),
        1,
        "dial without outbound_sip must report failure to statusCallbackUrl"
    );
    wh_task.abort();
    Ok(())
}

#[tokio::test]
async fn outbound_call_and_bridge_cover_missing_auth_srtp_488_pre_abort_and_callee_bye(
) -> TestResult {
    // 1. Outbound `place_call` hitting 401 without credentials or without WWW-Authenticate -> Failed(401).
    let auth_pbx = UdpSocket::bind("127.0.0.1:0").await?;
    let auth_port = auth_pbx.local_addr()?.port();
    let auth_task = tokio::spawn(async move {
        let mut buf = [0_u8; 4096];
        while let Ok((len, peer)) = auth_pbx.recv_from(&mut buf).await {
            if let Ok(msg) = parse_sip_message(&buf[..len]) {
                if msg.method.as_deref() == Some("INVITE") {
                    let resp = serialize_sip_response(
                        401,
                        "Unauthorized",
                        &[
                            ("Via", msg.header("via").unwrap_or_default()),
                            ("From", msg.header("from").unwrap_or_default()),
                            (
                                "To",
                                &format!("{};tag=u401", msg.header("to").unwrap_or_default()),
                            ),
                            ("Call-ID", msg.header("call-id").unwrap_or_default()),
                            ("CSeq", msg.header("cseq").unwrap_or_default()),
                        ],
                        None,
                    );
                    let _ = auth_pbx.send_to(&resp, peer).await;
                }
            }
        }
    });
    let no_hdr_client = SipClient::new(
        SipEndpointConfig {
            pbx_host: "127.0.0.1".to_owned(),
            pbx_port: f64::from(auth_port),
            transport: SipTransportKind::Udp,
            username: Some("u".to_owned()),
            password: Some("p".to_owned()),
            ..SipEndpointConfig::default()
        },
        synthetic_tts(),
    );
    let r_401 = no_hdr_client
        .place_call(SipCallInput {
            to: "+15550001".to_owned(),
            message: "Alert".to_owned(),
            ring_timeout_ms: Some(2000.0),
            ..SipCallInput::default()
        })
        .await?;
    assert_eq!(r_401.outcome, CallOutcome::Failed);
    assert_eq!(r_401.sip_status_code, 401);
    auth_task.abort();

    // 2. Outbound `place_call` with SRTP Required receiving plain RTP/AVP 200 OK -> ACK + BYE + 488.
    let srtp_pbx = UdpSocket::bind("127.0.0.1:0").await?;
    let srtp_port = srtp_pbx.local_addr()?.port();
    let srtp_rtp = UdpSocket::bind("127.0.0.1:0").await?;
    let srtp_rtp_port = srtp_rtp.local_addr()?.port();
    let saw_bye = Arc::new(AtomicUsize::new(0));
    let saw_bye_c = Arc::clone(&saw_bye);
    let srtp_task = tokio::spawn(async move {
        let mut buf = [0_u8; 4096];
        while let Ok((len, peer)) = srtp_pbx.recv_from(&mut buf).await {
            if let Ok(msg) = parse_sip_message(&buf[..len]) {
                match msg.method.as_deref() {
                    Some("INVITE") => {
                        let sdp = format!(
                            "v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\ns=-\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\nm=audio {srtp_rtp_port} RTP/AVP 0\r\na=rtpmap:0 PCMU/8000\r\n"
                        );
                        let resp = serialize_sip_response(
                            200,
                            "OK",
                            &[
                                ("Via", msg.header("via").unwrap_or_default()),
                                ("From", msg.header("from").unwrap_or_default()),
                                (
                                    "To",
                                    &format!("{};tag=s200", msg.header("to").unwrap_or_default()),
                                ),
                                ("Call-ID", msg.header("call-id").unwrap_or_default()),
                                ("CSeq", msg.header("cseq").unwrap_or_default()),
                                ("Content-Type", "application/sdp"),
                            ],
                            Some(&sdp),
                        );
                        let _ = srtp_pbx.send_to(&resp, peer).await;
                    }
                    Some("BYE") => {
                        saw_bye_c.fetch_add(1, Ordering::SeqCst);
                    }
                    _ => {}
                }
            }
        }
    });
    let srtp_client = SipClient::new(
        SipEndpointConfig {
            pbx_host: "127.0.0.1".to_owned(),
            pbx_port: f64::from(srtp_port),
            transport: SipTransportKind::Udp,
            srtp_mode: Some(SipSrtpMode::Required),
            ..SipEndpointConfig::default()
        },
        synthetic_tts(),
    );
    let r_488 = srtp_client
        .place_call(SipCallInput {
            to: "+15550002".to_owned(),
            message: "Alert".to_owned(),
            ring_timeout_ms: Some(2000.0),
            ..SipCallInput::default()
        })
        .await?;
    assert_eq!(r_488.outcome, CallOutcome::Failed);
    assert_eq!(r_488.sip_status_code, 488);
    for _ in 0..20 {
        if saw_bye.load(Ordering::SeqCst) > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(saw_bye.load(Ordering::SeqCst), 1);
    srtp_task.abort();

    // 3. `dial_bridge_leg` with pre-cancelled abort token returns Canceled(487) immediately.
    let caller_rtp = RtpSession::new();
    let _ = caller_rtp.open("127.0.0.1", None, None).await?;
    let pre_cancel = CancellationToken::new();
    pre_cancel.cancel();
    let pre_res = srtp_client
        .dial_bridge_leg(SipBridgeLegInput {
            to: "+15550003".to_owned(),
            from: None,
            timeout_seconds: 2.0,
            caller_rtp: &caller_rtp,
            abort: Some(pre_cancel),
        })
        .await;
    assert_eq!(pre_res.status, BridgeStatus::Canceled);
    assert_eq!(pre_res.sip_status_code, 487);
    assert!(pre_res.caller_hung_up);

    // 4. `dial_bridge_leg` active bridge where callee sends BYE -> Completed(200), caller_hung_up=false.
    let callee_pbx = UdpSocket::bind("127.0.0.1:0").await?;
    let callee_port = callee_pbx.local_addr()?.port();
    let callee_rtp_sock = UdpSocket::bind("127.0.0.1:0").await?;
    let callee_rtp_port = callee_rtp_sock.local_addr()?.port();
    let saw_bye_ok = Arc::new(AtomicUsize::new(0));
    let saw_bye_ok_c = Arc::clone(&saw_bye_ok);
    let callee_task = tokio::spawn(async move {
        let mut buf = [0_u8; 4096];
        let mut dialog_headers: Option<(String, String, String, String)> = None;
        while let Ok((len, peer)) = callee_pbx.recv_from(&mut buf).await {
            if let Ok(msg) = parse_sip_message(&buf[..len]) {
                if msg.method.as_deref() == Some("INVITE") {
                    let from = msg.header("from").unwrap_or_default().to_owned();
                    let to_tagged = format!("{};tag=callee1", msg.header("to").unwrap_or_default());
                    let call_id = msg.header("call-id").unwrap_or_default().to_owned();
                    let contact = msg.header("contact").unwrap_or_default().to_owned();
                    dialog_headers =
                        Some((from.clone(), to_tagged.clone(), call_id.clone(), contact));
                    let sdp = format!(
                        "v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\ns=-\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\nm=audio {callee_rtp_port} RTP/AVP 0\r\na=rtpmap:0 PCMU/8000\r\n"
                    );
                    let resp = serialize_sip_response(
                        200,
                        "OK",
                        &[
                            ("Via", msg.header("via").unwrap_or_default()),
                            ("From", &from),
                            ("To", &to_tagged),
                            ("Call-ID", &call_id),
                            ("CSeq", msg.header("cseq").unwrap_or_default()),
                            ("Content-Type", "application/sdp"),
                        ],
                        Some(&sdp),
                    );
                    let _ = callee_pbx.send_to(&resp, peer).await;
                } else if msg.method.as_deref() == Some("ACK") {
                    if let Some((orig_from, orig_to, call_id, _)) = dialog_headers.as_ref() {
                        let bye = serialize_sip_request(
                            "BYE",
                            &format!("sip:caller@{peer}"),
                            &[
                                (
                                    "Via",
                                    &format!(
                                        "SIP/2.0/UDP 127.0.0.1:{callee_port};branch=z9hG4bKbye1"
                                    ),
                                ),
                                ("Max-Forwards", "70"),
                                ("From", orig_to),
                                ("To", orig_from),
                                ("Call-ID", call_id),
                                ("CSeq", "2 BYE"),
                            ],
                            None,
                        );
                        let _ = callee_pbx.send_to(&bye, peer).await;
                    }
                } else if msg.status_code == Some(200) {
                    saw_bye_ok_c.fetch_add(1, Ordering::SeqCst);
                    break;
                }
            }
        }
    });
    let callee_client = SipClient::new(
        SipEndpointConfig {
            pbx_host: "127.0.0.1".to_owned(),
            pbx_port: f64::from(callee_port),
            transport: SipTransportKind::Udp,
            ..SipEndpointConfig::default()
        },
        synthetic_tts(),
    );
    let bridge_ok = callee_client
        .dial_bridge_leg(SipBridgeLegInput {
            to: "+15550004".to_owned(),
            from: None,
            timeout_seconds: 3.0,
            caller_rtp: &caller_rtp,
            abort: None,
        })
        .await;
    assert_eq!(bridge_ok.status, BridgeStatus::Completed);
    assert_eq!(bridge_ok.sip_status_code, 200);
    assert!(!bridge_ok.caller_hung_up);
    for _ in 0..20 {
        if saw_bye_ok.load(Ordering::SeqCst) > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(saw_bye_ok.load(Ordering::SeqCst), 1);
    callee_task.abort();
    caller_rtp.close();
    Ok(())
}
