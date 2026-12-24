//! Your own certificate authority reaches the gateway as Node's did, through
//! `NODE_EXTRA_CA_CERTS` (the chart's `ssl.trustedCaBundle` and Compose's
//! `TRUSTED_CA_CERTIFICATES_FILE` set it), ported from
//! `Tests/TrustedCaTls.test.ts`: without it, SIP over TLS to a PBX whose
//! certificate the CA signed is refused in OpenSSL's words and an HTTPS
//! callback is not delivered; with it, both are trusted. A process reads the
//! file once, as it starts, so each case is a child process of its own.
use crate::common;
use std::convert::Infallible;
use std::ffi::OsString;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};

use crate::common::{port_of, post_json, recv_from, reply, udp, TestResult};
use ou_http_kit::testing::{run_again, TestCa};
use ou_sip_gateway::client::SipClient;
use ou_sip_gateway::server::{GatewayServerConfig, SipVoiceGatewayServer};
use ou_sip_gateway::sip_message::extract_sip_stream_messages;
use ou_sip_gateway::transport::{SipEndpointConfig, SipTransportKind};
use ou_sip_gateway::tts::{TtsBackendKind, TtsEngine, TtsEngineConfig, TtsPreference};
use ou_sip_gateway::verify_gateway_signature;

/// Set in a child: the parent's servers, as JSON.
const CHILD: &str = "OU_SIP_GATEWAY_TRUSTED_CA_CHILD";
const TEST: &str = "trusted_ca::your_own_ca_is_trusted_through_node_extra_ca_certs";
const SECRET: &str = "test-internal-pki-hmac-secret";

fn tls_endpoint(port: u16) -> SipEndpointConfig {
    SipEndpointConfig {
        pbx_host: "127.0.0.1".to_string(),
        pbx_port: f64::from(port),
        transport: SipTransportKind::Tls,
        ..SipEndpointConfig::default()
    }
}

/// The child: asks the PBX over TLS, and places a call whose outcome goes
/// to the HTTPS callback; prints what happened.
async fn child(spec: &str) -> TestResult {
    let spec: Value = serde_json::from_str(spec)?;
    let tls_port = u16::try_from(spec["tlsPort"].as_u64().unwrap_or_default())?;
    let udp_port = spec["udpPort"].as_u64().unwrap_or_default();
    let callback = spec["callback"].as_str().unwrap_or_default().to_string();
    let tts = Arc::new(TtsEngine::new(TtsEngineConfig {
        engine_preference: TtsPreference::Only(TtsBackendKind::Synthetic),
        ..TtsEngineConfig::default()
    }));

    let ping = SipClient::new(tls_endpoint(tls_port), Arc::clone(&tts))
        .ping_options(2000)
        .await;
    let (sip_ok, sip_status, sip_error, sip_code) = match &ping {
        Ok(ping) => (ping.ok, ping.status_code, String::new(), None),
        Err(error) => (false, 0, error.to_string(), error.certificate_code()),
    };

    let gateway = SipVoiceGatewayServer::new(GatewayServerConfig {
        port: 0,
        host: Some("127.0.0.1".to_string()),
        gateway_secret: Some(SECRET.to_string()),
        default_sip: Some(tls_endpoint(tls_port)),
        tts_engine: TtsPreference::Only(TtsBackendKind::Synthetic),
        ..GatewayServerConfig::default()
    });
    let url = format!("http://127.0.0.1:{}", gateway.start().await?);
    // Trusted: over TLS, unanswered, a no-answer. Not: over UDP to a busy PBX.
    let sip = if sip_ok {
        json!({})
    } else {
        json!({"pbxHost": "127.0.0.1", "pbxPort": udp_port, "transport": "udp"})
    };
    let (call_status, call) = post_json(
        &format!("{url}/call"),
        &json!({
            "callId": "ca-test-call",
            "to": "+15551234567",
            "message": "Internal CA test",
            "sync": true,
            "ringTimeoutMs": 500,
            "statusCallbackUrl": callback,
            "sip": sip,
        }),
        Some(SECRET),
    )
    .await?;
    gateway.stop().await;

    println!(
        "CHILD_RESULT {}",
        json!({
            "sipOk": sip_ok,
            "sipStatus": sip_status,
            "sipError": sip_error,
            "sipCode": sip_code,
            "callHttpStatus": call_status,
            "callId": call["callId"],
            "outcome": call["outcome"],
        })
    );
    Ok(())
}

fn child_result(stdout: &str) -> Result<Value, common::TestError> {
    // libtest prints the test's name on the line before what it prints.
    let line = stdout
        .lines()
        .find_map(|line| line.split_once("CHILD_RESULT ").map(|(_, result)| result))
        .ok_or_else(|| format!("the child printed no result:\n{stdout}"))?;
    Ok(serde_json::from_str(line)?)
}

#[derive(Debug, Clone)]
struct Callback {
    body: Value,
    signature_valid: bool,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn your_own_ca_is_trusted_through_node_extra_ca_certs() -> TestResult {
    if let Ok(spec) = std::env::var(CHILD) {
        return child(&spec).await;
    }

    let ca = TestCa::new("OneUptime Test Internal CA")?;
    let ca_file = ca.pem_file()?;
    let acceptor =
        tokio_rustls::TlsAcceptor::from(Arc::new(ca.server_config(&["localhost", "127.0.0.1"])?));

    // An HTTPS callback receiver with a certificate the CA signed.
    let callbacks: Arc<Mutex<Vec<Callback>>> = Arc::new(Mutex::new(Vec::new()));
    let https = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let https_port = https.local_addr()?.port();
    let https_task = {
        let (acceptor, callbacks) = (acceptor.clone(), Arc::clone(&callbacks));
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = https.accept().await else {
                    return;
                };
                let (acceptor, callbacks) = (acceptor.clone(), Arc::clone(&callbacks));
                tokio::spawn(async move {
                    let Ok(tls) = acceptor.accept(stream).await else {
                        return;
                    };
                    let service =
                        service_fn(move |request: http::Request<hyper::body::Incoming>| {
                            let callbacks = Arc::clone(&callbacks);
                            async move {
                                let signature = request
                                    .headers()
                                    .get("x-oneuptime-signature")
                                    .and_then(|value| value.to_str().ok())
                                    .map(str::to_string);
                                let raw = request
                                    .into_body()
                                    .collect()
                                    .await
                                    .map(|b| b.to_bytes())
                                    .unwrap_or_default();
                                let raw = String::from_utf8_lossy(&raw).into_owned();
                                if let Ok(mut all) = callbacks.lock() {
                                    all.push(Callback {
                                        body: serde_json::from_str(&raw).unwrap_or(Value::Null),
                                        signature_valid: verify_gateway_signature(
                                            &raw,
                                            signature.as_deref(),
                                            Some(SECRET),
                                        ),
                                    });
                                }
                                Ok::<_, Infallible>(http::Response::new(Full::new(
                                    Bytes::from_static(b"{\"ok\":true}"),
                                )))
                            }
                        });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(tls), service)
                        .await;
                });
            }
        })
    };

    // A PBX over TLS that answers OPTIONS, and leaves an INVITE unanswered.
    let tls_sip = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let tls_port = tls_sip.local_addr()?.port();
    let tls_task = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        loop {
            let Ok((stream, _)) = tls_sip.accept().await else {
                return;
            };
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(tls) = acceptor.accept(stream).await else {
                    return;
                };
                let (mut reader, mut writer) = tokio::io::split(tls);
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
                        let to = format!("{};tag=mockpbxtls", msg.header("to").unwrap_or_default());
                        let answer = match msg.method.as_deref() {
                            Some("OPTIONS") => reply(&msg, 200, "OK", &to, &[], None),
                            // Nobody picks up.
                            Some("INVITE") => reply(&msg, 180, "Ringing", &to, &[], None),
                            _ => continue,
                        };
                        let _ = writer.write_all(&answer).await;
                    }
                }
            });
        }
    });

    // A PBX over UDP that is busy.
    let busy = udp().await?;
    let udp_port = port_of(&busy)?;
    let busy_task = {
        let busy = Arc::clone(&busy);
        tokio::spawn(async move {
            while let Some((buf, from)) = recv_from(&busy, Duration::from_secs(120)).await {
                let Ok(msg) = ou_sip_gateway::sip_message::parse_sip_message(&buf) else {
                    continue;
                };
                if msg.method.as_deref() == Some("INVITE") {
                    let to = format!("{};tag=busy", msg.header("to").unwrap_or_default());
                    let _ = busy
                        .send_to(&reply(&msg, 486, "Busy Here", &to, &[], None), from)
                        .await;
                }
            }
        })
    };

    let spec = json!({
        "tlsPort": tls_port,
        "udpPort": udp_port,
        "callback": format!("https://127.0.0.1:{https_port}/callback"),
    })
    .to_string();
    let recorded = || callbacks.lock().map(|all| all.clone()).unwrap_or_default();

    // 1. Without NODE_EXTRA_CA_CERTS.
    let untrusted = child_result(
        &run_again(
            TEST,
            &[(CHILD, OsString::from(&spec))],
            &["NODE_EXTRA_CA_CERTS", "NODE_TLS_REJECT_UNAUTHORIZED"],
        )
        .await?,
    )?;
    assert_eq!(untrusted["sipOk"], false, "{untrusted}");
    assert_eq!(
        untrusted["sipCode"], "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
        "{untrusted}"
    );
    assert_eq!(
        untrusted["sipError"], "unable to verify the first certificate",
        "{untrusted}"
    );
    assert_eq!(untrusted["callHttpStatus"], 200);
    assert_eq!(untrusted["outcome"], "busy");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        recorded().is_empty(),
        "a callback reached a server the gateway does not trust"
    );

    // 2. With it.
    let trusted = child_result(
        &run_again(
            TEST,
            &[
                (CHILD, OsString::from(&spec)),
                ("NODE_EXTRA_CA_CERTS", ca_file.path().as_os_str().to_owned()),
            ],
            &["NODE_TLS_REJECT_UNAUTHORIZED"],
        )
        .await?,
    )?;
    assert_eq!(trusted["sipOk"], true, "{trusted}");
    assert_eq!(trusted["sipStatus"], 200);
    assert_eq!(trusted["callHttpStatus"], 200);
    assert_eq!(trusted["callId"], "ca-test-call");
    assert_eq!(trusted["outcome"], "no-answer");
    let delivered = recorded();
    assert_eq!(delivered.len(), 1, "{delivered:?}");
    assert!(delivered[0].signature_valid);
    assert_eq!(delivered[0].body["callId"], "ca-test-call");
    assert_eq!(delivered[0].body["status"], "no-answer");
    assert_eq!(delivered[0].body["sipStatusCode"], 408);

    https_task.abort();
    tls_task.abort();
    busy_task.abort();
    Ok(())
}

#[tokio::test]
async fn a_pbx_certificate_for_another_name_or_unchecked_on_request() -> TestResult {
    if std::env::var(CHILD).is_ok() {
        return Ok(());
    }
    let ca = TestCa::new("Name Test CA")?;
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(ca.server_config(&["pbx.example"])?));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let server = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(tls) = acceptor.accept(stream).await else {
                    return;
                };
                let (mut reader, mut writer) = tokio::io::split(tls);
                let mut buf = Vec::new();
                let mut chunk = [0_u8; 4096];
                while let Ok(len) = reader.read(&mut chunk).await {
                    if len == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..len]);
                    let (messages, remainder) = extract_sip_stream_messages(&buf);
                    buf = remainder;
                    for msg in messages {
                        let to = format!("{};tag=n", msg.header("to").unwrap_or_default());
                        let _ = writer
                            .write_all(&reply(&msg, 200, "OK", &to, &[], None))
                            .await;
                    }
                }
            });
        }
    });
    let tts = Arc::new(TtsEngine::default());

    // The CA is trusted, but the certificate names pbx.example, not 127.0.0.1.
    let mismatch = SipClient::new(
        SipEndpointConfig {
            custom_ca_pem: Some(ca.pem()),
            ..tls_endpoint(port)
        },
        Arc::clone(&tts),
    )
    .ping_options(2000)
    .await
    .err()
    .ok_or("a certificate for another name was taken")?;
    assert_eq!(
        mismatch.certificate_code(),
        Some("ERR_TLS_CERT_ALTNAME_INVALID")
    );
    assert!(
        mismatch
            .to_string()
            .starts_with("Hostname/IP does not match certificate's altnames"),
        "{mismatch}"
    );

    // rejectUnauthorized: false takes it, as Node took it.
    let unchecked = SipClient::new(
        SipEndpointConfig {
            reject_unauthorized: Some(false),
            ..tls_endpoint(port)
        },
        tts,
    )
    .ping_options(2000)
    .await?;
    assert!(unchecked.ok);
    assert_eq!(unchecked.status_code, 200);
    server.abort();
    Ok(())
}
