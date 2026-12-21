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
use ou_sip_gateway::inbound::{SipInboundServer, SipInboundServerConfig, SipInboundTransportMode};
use ou_sip_gateway::rtp::RtpSession;
use ou_sip_gateway::server::{GatewayServerConfig, SipVoiceGatewayServer};
use ou_sip_gateway::sip_message::{serialize_sip_request, serialize_sip_response};
use ou_sip_gateway::tts::{TtsBackendKind, TtsEngine, TtsEngineConfig, TtsPreference};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};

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
