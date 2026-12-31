//! The registrar's tests, ported from `Tests/SipRegistrar.test.ts`: REGISTER
//! over UDP with an MD5 challenge and the deregistration when it stops, over
//! TCP with a SHA-256 proxy challenge and a user of its own, over TLS with
//! your own CA, a 423 and the refresh before expiry, the backoff and the
//! degraded health it reports without the password, and the Contact the
//! inbound server is reached at.
use crate::common;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::common::{
    eventually, get_json, port_of, post_json, recv_from, reply, udp, verify_digest, Shared,
    TestResult,
};
use ou_http_kit::testing::TestCa;
use ou_sip_gateway::inbound::{SipInboundServer, SipInboundServerConfig, SipInboundTransportMode};
use ou_sip_gateway::registrar::{SipRegistrar, SipRegistrarConfig, SipRegistrationState};
use ou_sip_gateway::server::{GatewayServerConfig, SipVoiceGatewayServer};
use ou_sip_gateway::sip_message::{
    extract_sip_stream_messages, parse_cseq_header, parse_sip_message, serialize_sip_request,
    SipMessage,
};
use ou_sip_gateway::transport::{SipEndpointConfig, SipTransportKind};
use ou_sip_gateway::tts::{TtsBackendKind, TtsEngine, TtsEngineConfig, TtsPreference};

/// How a PBX of the tests answers a request; `None` answers nothing.
type Answerer = Arc<dyn Fn(&SipMessage) -> Option<Vec<u8>> + Send + Sync>;

fn endpoint(port: u16, transport: SipTransportKind) -> SipEndpointConfig {
    SipEndpointConfig {
        pbx_host: "127.0.0.1".to_string(),
        pbx_port: f64::from(port),
        transport,
        ..SipEndpointConfig::default()
    }
}

#[derive(Debug, Clone)]
struct Seen {
    call_id: String,
    cseq: u64,
    expires: String,
    has_auth: bool,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn udp_register_answers_a_401_md5_keeps_its_call_id_and_deregisters_on_stop() -> TestResult {
    let realm = "pbx.wazo.local";
    let nonce = "udp-nonce-123";
    let password = "super-secret-udp-pass";
    let sock = udp().await?;
    let seen: Arc<Shared<Vec<Seen>>> = Shared::new(Vec::new());
    let task = {
        let (sock, seen) = (Arc::clone(&sock), Arc::clone(&seen));
        tokio::spawn(async move {
            while let Some((buf, from)) = recv_from(&sock, Duration::from_secs(30)).await {
                let Ok(msg) = parse_sip_message(&buf) else {
                    continue;
                };
                if msg.method.as_deref() != Some("REGISTER") {
                    continue;
                }
                let to = msg.header("to").unwrap_or_default().to_string();
                let expires = msg.header("expires").unwrap_or_default().to_string();
                let contact = msg.header("contact").unwrap_or_default().to_string();
                let auth = msg.header("authorization").map(str::to_string);
                seen.update(|all| {
                    all.push(Seen {
                        call_id: msg.header("call-id").unwrap_or_default().to_string(),
                        cseq: parse_cseq_header(msg.header("cseq")).map_or(0, |(seq, _)| seq),
                        expires: expires.clone(),
                        has_auth: auth.is_some(),
                    });
                });
                let Some(auth) = auth else {
                    let challenge = format!(
                        "Digest realm=\"{realm}\", nonce=\"{nonce}\", qop=\"auth\", algorithm=MD5"
                    );
                    let _ = sock
                        .send_to(
                            &reply(
                                &msg,
                                401,
                                "Unauthorized",
                                &format!("{to};tag=reg401"),
                                &[("WWW-Authenticate", &challenge)],
                                None,
                            ),
                            from,
                        )
                        .await;
                    continue;
                };
                let uri = msg.request_uri.clone().unwrap_or_default();
                let valid = verify_digest(
                    &auth,
                    false,
                    "oneuptime-trunk",
                    password,
                    realm,
                    nonce,
                    "REGISTER",
                    &uri,
                    true,
                );
                let (code, reason) = if valid {
                    (200, "OK")
                } else {
                    (403, "Forbidden")
                };
                let granted_contact = if expires == "0" {
                    contact.clone()
                } else {
                    format!("{contact};expires=120")
                };
                let granted = if expires == "0" { "0" } else { "120" };
                let _ = sock
                    .send_to(
                        &reply(
                            &msg,
                            code,
                            reason,
                            &format!("{to};tag=reg200"),
                            &[("Contact", &granted_contact), ("Expires", granted)],
                            None,
                        ),
                        from,
                    )
                    .await;
            }
        })
    };

    let registrar = SipRegistrar::new(SipRegistrarConfig {
        sip: SipEndpointConfig {
            domain: Some("pbx.wazo.local".to_string()),
            username: Some("oneuptime-trunk".to_string()),
            password: Some(password.to_string()),
            ..endpoint(port_of(&sock)?, SipTransportKind::Udp)
        },
        expires_seconds: Some(300.0),
        contact_host: Some("127.0.0.1".to_string()),
        contact_port: Some(5060),
        jitter_ratio: Some(0.0),
        ..SipRegistrarConfig::default()
    });

    assert!(registrar.start().await);
    let status = registrar.status();
    assert_eq!(status.state, SipRegistrationState::Registered);
    assert_eq!(status.expires_seconds, Some(120));
    assert_eq!(status.consecutive_failures, 0);
    assert!(!status.degraded);
    assert!(status.last_registered_at.is_some());
    assert!(status.expires_at.is_some());
    assert_eq!(
        status.contact_uri.as_deref(),
        Some("sip:oneuptime-trunk@127.0.0.1:5060;transport=udp")
    );
    // As Node's toISOString() wrote it.
    let at = status.last_registered_at.unwrap_or_default();
    assert!(at.ends_with('Z') && at.len() == 24, "{at}");
    // A second start says how the first went, and registers nothing more.
    assert!(registrar.start().await);

    registrar.stop().await;
    let seen = seen.get();
    // REGISTER, REGISTER with the answer, Expires: 0, Expires: 0 with the answer.
    assert!(seen.len() >= 4, "{seen:?}");
    assert_eq!(
        seen.iter()
            .map(|s| s.call_id.clone())
            .collect::<std::collections::HashSet<_>>()
            .len(),
        1
    );
    assert!(
        seen.windows(2).all(|pair| pair[1].cseq > pair[0].cseq),
        "{seen:?}"
    );
    let last = seen.last().ok_or("nothing seen")?;
    assert_eq!(last.expires, "0");
    assert!(last.has_auth);
    assert_eq!(seen[0].expires, "300");
    task.abort();
    Ok(())
}

async fn serve_sip_stream<S>(stream: S, answer: Answerer)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (mut reader, mut writer) = tokio::io::split(stream);
    let mut buf = Vec::new();
    let mut chunk = [0_u8; 4096];
    loop {
        let Ok(len) = reader.read(&mut chunk).await else {
            return;
        };
        if len == 0 {
            return;
        }
        buf.extend_from_slice(&chunk[..len]);
        let (messages, remainder) = extract_sip_stream_messages(&buf);
        buf = remainder;
        for msg in messages {
            if let Some(response) = answer(&msg) {
                let _ = writer.write_all(&response).await;
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tcp_register_answers_a_407_sha256_proxy_challenge_as_its_auth_user() -> TestResult {
    let realm = "pbx.corp.local";
    let nonce = "tcp-sha256-nonce";
    let password = "sha256-pass-secret";
    let authenticated = Arc::new(AtomicBool::new(false));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let answer: Answerer = {
        let authenticated = Arc::clone(&authenticated);
        Arc::new(move |msg: &SipMessage| {
            if msg.method.as_deref() != Some("REGISTER") {
                return None;
            }
            let to = msg.header("to").unwrap_or_default();
            let Some(auth) = msg.header("proxy-authorization") else {
                let challenge =
                    format!("Digest realm=\"{realm}\", nonce=\"{nonce}\", algorithm=SHA-256");
                return Some(reply(
                    msg,
                    407,
                    "Proxy Authentication Required",
                    &format!("{to};tag=proxy407"),
                    &[("Proxy-Authenticate", &challenge)],
                    None,
                ));
            };
            let uri = msg.request_uri.clone().unwrap_or_default();
            let ok = verify_digest(
                auth,
                true,
                "auth-id-99",
                password,
                realm,
                nonce,
                "REGISTER",
                &uri,
                false,
            );
            authenticated.store(ok, Ordering::SeqCst);
            let (code, reason) = if ok { (200, "OK") } else { (403, "Forbidden") };
            Some(reply(
                msg,
                code,
                reason,
                &format!("{to};tag=proxy200"),
                &[("Expires", "240")],
                None,
            ))
        })
    };
    let server = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(serve_sip_stream(stream, Arc::clone(&answer)));
        }
    });

    let registrar = SipRegistrar::new(SipRegistrarConfig {
        sip: SipEndpointConfig {
            domain: Some(realm.to_string()),
            username: Some("trunk-aor".to_string()),
            password: Some(password.to_string()),
            ..endpoint(port, SipTransportKind::Tcp)
        },
        auth_username: Some("auth-id-99".to_string()),
        expires_seconds: Some(300.0),
        ..SipRegistrarConfig::default()
    });
    assert!(registrar.start().await);
    assert!(authenticated.load(Ordering::SeqCst));
    assert_eq!(registrar.status().expires_seconds, Some(240));
    assert!(registrar
        .status()
        .contact_uri
        .unwrap_or_default()
        .starts_with("sip:trunk-aor@127.0.0.1:"));
    registrar.stop().await;
    server.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tls_register_trusts_your_own_ca_and_answers_a_sha256_challenge() -> TestResult {
    let ca = TestCa::new("Registrar Test CA")?;
    let acceptor =
        tokio_rustls::TlsAcceptor::from(Arc::new(ca.server_config(&["localhost", "127.0.0.1"])?));
    let realm = "tls.pbx.gov";
    let nonce = "tls-nonce-42";
    let password = "tls-sip-pass";
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let answer: Answerer = Arc::new(move |msg: &SipMessage| {
        if msg.method.as_deref() != Some("REGISTER") {
            return None;
        }
        let to = msg.header("to").unwrap_or_default();
        let Some(auth) = msg.header("authorization") else {
            let challenge = format!(
                "Digest realm=\"{realm}\", nonce=\"{nonce}\", qop=\"auth\", algorithm=SHA-256"
            );
            return Some(reply(
                msg,
                401,
                "Unauthorized",
                &format!("{to};tag=tls401"),
                &[("WWW-Authenticate", &challenge)],
                None,
            ));
        };
        let uri = msg.request_uri.clone().unwrap_or_default();
        let ok = verify_digest(
            auth,
            true,
            "oneuptime",
            password,
            realm,
            nonce,
            "REGISTER",
            &uri,
            true,
        );
        let (code, reason) = if ok { (200, "OK") } else { (403, "Forbidden") };
        Some(reply(
            msg,
            code,
            reason,
            &format!("{to};tag=tls200"),
            &[("Expires", "180")],
            None,
        ))
    });
    let server = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let (acceptor, answer) = (acceptor.clone(), Arc::clone(&answer));
            tokio::spawn(async move {
                if let Ok(tls) = acceptor.accept(stream).await {
                    serve_sip_stream(tls, answer).await;
                }
            });
        }
    });

    let sip = SipEndpointConfig {
        domain: Some(realm.to_string()),
        username: Some("oneuptime".to_string()),
        password: Some(password.to_string()),
        custom_ca_pem: Some(ca.pem()),
        ..endpoint(port, SipTransportKind::Tls)
    };
    let registrar = SipRegistrar::new(SipRegistrarConfig {
        sip: sip.clone(),
        expires_seconds: Some(180.0),
        ..SipRegistrarConfig::default()
    });
    assert!(registrar.start().await);
    assert_eq!(registrar.status().state, SipRegistrationState::Registered);
    assert!(registrar
        .status()
        .contact_uri
        .unwrap_or_default()
        .ends_with(";transport=tls"));
    registrar.stop().await;

    // Without the CA the certificate is refused, in OpenSSL's words.
    let untrusting = SipRegistrar::new(SipRegistrarConfig {
        sip: SipEndpointConfig {
            custom_ca_pem: None,
            ..sip
        },
        initial_backoff_ms: Some(60_000.0),
        ..SipRegistrarConfig::default()
    });
    assert!(!untrusting.start().await);
    let status = untrusting.status();
    assert_eq!(status.state, SipRegistrationState::Failed);
    assert_eq!(
        status.last_error.as_deref(),
        Some("unable to verify the first certificate")
    );
    untrusting.stop().await;
    server.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_423_is_retried_with_min_expires_and_the_registration_refreshes_before_it_ends(
) -> TestResult {
    let sock = udp().await?;
    let expires_seen: Arc<Shared<Vec<(u64, String, u64)>>> = Shared::new(Vec::new());
    let task = {
        let (sock, seen) = (Arc::clone(&sock), Arc::clone(&expires_seen));
        tokio::spawn(async move {
            let mut sent_423 = false;
            while let Some((buf, from)) = recv_from(&sock, Duration::from_secs(30)).await {
                let Ok(msg) = parse_sip_message(&buf) else {
                    continue;
                };
                if msg.method.as_deref() != Some("REGISTER") {
                    continue;
                }
                let to = msg.header("to").unwrap_or_default().to_string();
                let expires: u64 = msg.header("expires").unwrap_or("0").parse().unwrap_or(0);
                if expires > 0 {
                    let cseq = parse_cseq_header(msg.header("cseq")).map_or(0, |(seq, _)| seq);
                    seen.update(|all| {
                        all.push((
                            expires,
                            msg.header("call-id").unwrap_or_default().to_string(),
                            cseq,
                        ))
                    });
                }
                if !sent_423 && expires < 2 {
                    sent_423 = true;
                    let _ = sock
                        .send_to(
                            &reply(
                                &msg,
                                423,
                                "Interval Too Brief",
                                &format!("{to};tag=reg423"),
                                &[("Min-Expires", "2")],
                                None,
                            ),
                            from,
                        )
                        .await;
                    continue;
                }
                let granted = expires.to_string();
                let _ = sock
                    .send_to(
                        &reply(
                            &msg,
                            200,
                            "OK",
                            &format!("{to};tag=reg200"),
                            &[("Expires", &granted)],
                            None,
                        ),
                        from,
                    )
                    .await;
            }
        })
    };

    let registrar = SipRegistrar::new(SipRegistrarConfig {
        sip: SipEndpointConfig {
            username: Some("refresh-trunk".to_string()),
            ..endpoint(port_of(&sock)?, SipTransportKind::Udp)
        },
        expires_seconds: Some(1.0),
        // A refresh 200 ms into the 2 s granted.
        refresh_ratio: Some(0.1),
        jitter_ratio: Some(0.0),
        ..SipRegistrarConfig::default()
    });
    assert!(registrar.start().await);
    let seen = expires_seen.get();
    assert_eq!(
        seen.iter().take(2).map(|(e, _, _)| *e).collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert_eq!(registrar.status().expires_seconds, Some(2));

    assert!(
        eventually(Duration::from_secs(2), || expires_seen.get().len() >= 3).await,
        "no refresh: {:?}",
        expires_seen.get()
    );
    let seen = expires_seen.get();
    assert_eq!(seen[2].0, 2);
    assert_eq!(
        seen.iter()
            .map(|(_, id, _)| id.clone())
            .collect::<std::collections::HashSet<_>>()
            .len(),
        1
    );
    assert!(seen[2].2 > seen[1].2);
    registrar.stop().await;
    task.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn persistent_503s_back_off_report_degraded_health_without_the_password_and_recover(
) -> TestResult {
    let secret_password = "never-leak-this-sip-pwd-999";
    let sock = udp().await?;
    let should_fail = Arc::new(AtomicBool::new(true));
    let task = {
        let (sock, should_fail) = (Arc::clone(&sock), Arc::clone(&should_fail));
        tokio::spawn(async move {
            while let Some((buf, from)) = recv_from(&sock, Duration::from_secs(30)).await {
                let Ok(msg) = parse_sip_message(&buf) else {
                    continue;
                };
                let to = msg.header("to").unwrap_or_default().to_string();
                let answer = match msg.method.as_deref() {
                    Some("OPTIONS") => {
                        reply(&msg, 200, "OK", &format!("{to};tag=opt200"), &[], None)
                    }
                    Some("REGISTER") if should_fail.load(Ordering::SeqCst) => reply(
                        &msg,
                        503,
                        &format!("Service Unavailable ({secret_password})"),
                        &format!("{to};tag=reg503"),
                        &[],
                        None,
                    ),
                    Some("REGISTER") => reply(
                        &msg,
                        200,
                        "OK",
                        &format!("{to};tag=reg200"),
                        &[("Expires", "300")],
                        None,
                    ),
                    _ => continue,
                };
                let _ = sock.send_to(&answer, from).await;
            }
        })
    };

    let sip = SipEndpointConfig {
        username: Some("degraded-trunk".to_string()),
        password: Some(secret_password.to_string()),
        ..endpoint(port_of(&sock)?, SipTransportKind::Udp)
    };
    let registrar = SipRegistrar::new(SipRegistrarConfig {
        sip: sip.clone(),
        initial_backoff_ms: Some(50.0),
        max_backoff_ms: Some(100.0),
        degraded_failure_threshold: Some(2.0),
        ..SipRegistrarConfig::default()
    });
    let gateway_secret = "test-gw-secret";
    let gateway = SipVoiceGatewayServer::new(GatewayServerConfig {
        port: 0,
        host: Some("127.0.0.1".to_string()),
        gateway_secret: Some(gateway_secret.to_string()),
        tts_engine: TtsPreference::Only(TtsBackendKind::Synthetic),
        default_sip: Some(sip),
        registrar: Some(registrar.clone()),
        ..GatewayServerConfig::default()
    });
    let url = format!("http://127.0.0.1:{}", gateway.start().await?);

    assert!(!registrar.start().await);
    // One failure is below the threshold of two.
    assert!(!registrar.status().degraded);

    assert!(!registrar.register_once().await);
    let status = registrar.status();
    assert_eq!(status.state, SipRegistrationState::Failed);
    assert!(status.degraded);
    let last_error = status.last_error.unwrap_or_default();
    assert!(!last_error.contains(secret_password), "{last_error}");
    assert_eq!(
        last_error,
        "SIP REGISTER failed with 503 Service Unavailable (***)"
    );

    let response = common::http()?.get(format!("{url}/healthz")).send().await?;
    assert_eq!(response.status().as_u16(), 503);
    let text = response.text().await?;
    assert!(!text.contains(secret_password));
    let health: Value = serde_json::from_str(&text)?;
    assert_eq!(health["ok"], false);
    assert_eq!(health["degraded"], true);
    assert_eq!(health["sipRegistration"]["state"], "failed");

    // It runs all the same, and says so to whoever would start it again.
    let (status, alive) = get_json(&format!("{url}/healthz?exclude=registration")).await?;
    assert_eq!(status, 200);
    assert_eq!(alive["ok"], true);
    assert_eq!(alive["sipRegistration"]["state"], "failed");
    let (status, _) = get_json(&format!("{url}/healthz?exclude=voices")).await?;
    assert_eq!(status, 503);

    let (status, test) =
        post_json(&format!("{url}/test"), &json!({}), Some(gateway_secret)).await?;
    assert_eq!(status, 200);
    assert!(!test.to_string().contains(secret_password));
    assert_eq!(test["sipRegistration"]["state"], "failed");

    should_fail.store(false, Ordering::SeqCst);
    assert!(registrar.register_once().await);
    let (status, health) = get_json(&format!("{url}/healthz")).await?;
    assert_eq!(status, 200);
    assert_eq!(health["ok"], true);
    assert!(health.get("degraded").is_none());
    assert_eq!(health["sipRegistration"]["state"], "registered");
    assert_eq!(health["sipRegistration"]["consecutiveFailures"], 0);

    registrar.stop().await;
    gateway.stop().await;
    task.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_registered_contact_is_where_the_inbound_server_answers() -> TestResult {
    let inbound = SipInboundServer::new(SipInboundServerConfig {
        listen_host: Some("127.0.0.1".to_string()),
        listen_port: 0,
        transport: SipInboundTransportMode::Udp,
        local_ip: Some("127.0.0.1".to_string()),
        allowed_ips: vec!["127.0.0.1".to_string()],
        incoming_call_webhook_url: "http://127.0.0.1:1/unused".to_string(),
        gateway_secret: None,
        outbound_sip: None,
        rtp_port_min: None,
        rtp_port_max: None,
        srtp_mode: None,
        frame_interval_ms: None,
        tts: Arc::new(TtsEngine::new(TtsEngineConfig {
            engine_preference: TtsPreference::Only(TtsBackendKind::Synthetic),
            ..TtsEngineConfig::default()
        })),
    });
    let (inbound_port, _) = inbound.start().await?;

    let pbx = udp().await?;
    let registered_contact: Arc<Shared<String>> = Shared::new(String::new());
    let task = {
        let (pbx, contact) = (Arc::clone(&pbx), Arc::clone(&registered_contact));
        tokio::spawn(async move {
            while let Some((buf, from)) = recv_from(&pbx, Duration::from_secs(30)).await {
                let Ok(msg) = parse_sip_message(&buf) else {
                    continue;
                };
                if msg.method.as_deref() != Some("REGISTER") {
                    continue;
                }
                contact.set(msg.header("contact").unwrap_or_default().to_string());
                let to = format!("{};tag=pbxreg", msg.header("to").unwrap_or_default());
                let _ = pbx
                    .send_to(
                        &reply(&msg, 200, "OK", &to, &[("Expires", "300")], None),
                        from,
                    )
                    .await;
            }
        })
    };

    let registrar = SipRegistrar::new(SipRegistrarConfig {
        sip: SipEndpointConfig {
            username: Some("inbound-did".to_string()),
            ..endpoint(port_of(&pbx)?, SipTransportKind::Udp)
        },
        contact_host: Some("127.0.0.1".to_string()),
        contact_port: Some(inbound_port),
        ..SipRegistrarConfig::default()
    });
    assert!(registrar.start().await);
    let contact = registered_contact.get();
    assert_eq!(
        contact,
        format!("<sip:inbound-did@127.0.0.1:{inbound_port};transport=udp>")
    );

    // The PBX sends an inbound request to the registered Contact.
    let probe = udp().await?;
    let options = serialize_sip_request(
        "OPTIONS",
        &format!("sip:inbound-did@127.0.0.1:{inbound_port}"),
        &[
            (
                "Via",
                &format!(
                    "SIP/2.0/UDP 127.0.0.1:{};branch=z9hG4bKreginbound",
                    port_of(&probe)?
                ),
            ),
            ("Max-Forwards", "70"),
            ("From", "<sip:pbx@127.0.0.1>;tag=pbxprobe"),
            ("To", &format!("<sip:inbound-did@127.0.0.1:{inbound_port}>")),
            ("Call-ID", "reg-inbound-probe@127.0.0.1"),
            ("CSeq", "1 OPTIONS"),
        ],
        None,
    );
    probe.send_to(&options, ("127.0.0.1", inbound_port)).await?;
    let (buf, _) = recv_from(&probe, Duration::from_secs(2))
        .await
        .ok_or("no answer")?;
    assert_eq!(parse_sip_message(&buf)?.status_code, Some(200));

    registrar.stop().await;
    inbound.stop().await;
    task.abort();
    Ok(())
}

/// When a 200 OK lists another registered phone with a long expiry before the gateway's own
/// Contact, the gateway must pick its own Contact's expiry and refresh on time (#21652).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn registrar_uses_own_contact_expiry_when_another_phone_is_listed_first() -> TestResult {
    let sock = udp().await?;
    let register_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let task = {
        let (sock, count) = (Arc::clone(&sock), Arc::clone(&register_count));
        tokio::spawn(async move {
            while let Some((buf, from)) = recv_from(&sock, Duration::from_secs(10)).await {
                let Ok(msg) = parse_sip_message(&buf) else {
                    continue;
                };
                if msg.method.as_deref() != Some("REGISTER") {
                    continue;
                }
                let to = msg.header("to").unwrap_or_default().to_string();
                let expires = msg.header("expires").unwrap_or("0").to_string();
                let own_contact = msg.header("contact").unwrap_or_default().to_string();
                if expires != "0" {
                    count.fetch_add(1, Ordering::SeqCst);
                }
                let own_entry = if expires == "0" {
                    own_contact
                } else {
                    format!("{own_contact};expires=1")
                };
                let _ = sock
                    .send_to(
                        &reply(
                            &msg,
                            200,
                            "OK",
                            &format!("{to};tag=multi200"),
                            &[
                                ("Contact", "<sip:1001@10.9.9.9:5060>;expires=60"),
                                ("Contact", &own_entry),
                            ],
                            None,
                        ),
                        from,
                    )
                    .await;
            }
        })
    };

    let registrar = SipRegistrar::new(SipRegistrarConfig {
        sip: SipEndpointConfig {
            domain: Some("pbx.local".to_string()),
            username: Some("1001".to_string()),
            ..endpoint(port_of(&sock)?, SipTransportKind::Udp)
        },
        expires_seconds: Some(300.0),
        contact_host: Some("127.0.0.1".to_string()),
        contact_port: Some(5060),
        refresh_ratio: Some(0.5),
        jitter_ratio: Some(0.0),
        ..SipRegistrarConfig::default()
    });

    assert!(registrar.start().await);
    assert_eq!(registrar.status().expires_seconds, Some(1));
    assert!(
        eventually(Duration::from_secs(3), || {
            register_count.load(Ordering::SeqCst) >= 2
        })
        .await,
        "expected second REGISTER refresh"
    );

    registrar.stop().await;
    task.abort();
    Ok(())
}
