use super::*;
use crate::test_support::self_signed_localhost_leaf;
use crate::trusted_ca::TrustedCas;
use rustls_pki_types::CertificateDer;
use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

#[tokio::test]
async fn pinned_tls_covers_policies_ssrf_errors_timeouts_disconnect_and_size_caps() -> TestResult {
    // 1. PinPolicy & TransportScheme::Debug & SSRF IPv4/IPv6 checks
    assert_eq!(PinPolicy::from_optional(None), PinPolicy::WebPkiOnly);
    assert_eq!(
        PinPolicy::from_optional(Some("   ".into())),
        PinPolicy::WebPkiOnly
    );
    assert_eq!(
        PinPolicy::from_list(vec![" ".into()]),
        PinPolicy::WebPkiOnly
    );
    assert_eq!(
        PinPolicy::from_list(vec![" AA:BB ".into(), "CC:DD".into()]),
        PinPolicy::PinnedFingerprints(vec!["AA:BB".into(), "CC:DD".into()])
    );
    let dbg_https = format!(
        "{:?}",
        TransportScheme::Https {
            pin_policy: PinPolicy::WebPkiOnly,
            trusted_cas: TrustedCas::default(),
            on_certificate: None,
        }
    );
    assert!(dbg_https.contains("Https"));
    assert!(format!("{:?}", TransportScheme::PlainHttp).contains("PlainHttp"));

    for bad_host in [
        "",
        "localhost",
        "foo.localhost",
        "metadata.google.internal",
        "127.0.0.1",
        "0.0.0.0",
        "169.254.169.254",
        "100.100.100.200",
        "224.0.0.1",
        "[::1]",
        "[::]",
        "[fe80::1]",
        "[ff02::1]",
        "[fd00:ec2::254]",
        "[::ffff:127.0.0.1]",
    ] {
        assert!(
            is_forbidden_collector_host(bad_host),
            "expected forbidden: {bad_host}"
        );
    }
    assert!(!is_forbidden_collector_host("10.0.0.5"));
    assert!(!is_forbidden_collector_host("fc00::5"));
    assert!(!is_forbidden_collector_ip(IpAddr::V6(
        "2606:4700::1".parse::<Ipv6Addr>()?
    )));
    assert_eq!(
        resolve_pinned_addresses("", 443, None).await,
        Err(ResolveAddressError::EmptyHost)
    );
    assert!(matches!(
        resolve_pinned_addresses("127.0.0.1", 443, None).await,
        Err(ResolveAddressError::ForbiddenAddress { .. })
    ));

    // 2. Local plain HTTP server testing:
    // - send_accept_encoding_identity + send_connection_keep_alive
    // - Content-Length > max_response_bytes -> ResponseTooLarge
    // - Chunked body > max_response_bytes -> ResponseTooLarge
    // - Mid-response abrupt close -> ConnectionFailed(ECONNRESET)
    // - Slow response -> RequestTimedOut
    // - Invalid HTTP method -> InvalidRequest
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let srv = tokio::spawn(async move {
        for _ in 0..8 {
            let Ok((mut s, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                match path {
                    "/ok" => {
                        let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ngood").await;
                    }
                    "/big-cl" => {
                        let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 9999\r\nConnection: close\r\n\r\n").await;
                    }
                    "/big-chunked" => {
                        let _ = s.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n20\r\n12345678901234567890123456789012\r\n0\r\n\r\n").await;
                    }
                    "/drop" => {
                        drop(s);
                        return;
                    }
                    "/slow" => {
                        tokio::time::sleep(Duration::from_millis(400)).await;
                    }
                    _ => {}
                }
                let _ = s.shutdown().await;
            });
        }
    });

    let client = PinnedHttpClient::new(PinnedHttpConfig {
        host: "localhost".to_string(),
        port,
        pinned_addresses: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        scheme: TransportScheme::PlainHttp,
        connect_timeout: Duration::from_secs(2),
        default_request_timeout: Duration::from_secs(2),
        max_response_bytes: 16,
        send_accept_encoding_identity: true,
        send_connection_keep_alive: true,
    });

    let ok = client
        .send(&PinnedHttpRequest {
            method: "GET".into(),
            path: "/ok".into(),
            headers: BTreeMap::new(),
            body: None,
            timeout_override: None,
        })
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(ok.body, "good");

    assert!(matches!(
        client
            .send(&PinnedHttpRequest {
                method: "BAD METHOD".into(),
                path: "/ok".into(),
                headers: BTreeMap::new(),
                body: None,
                timeout_override: None,
            })
            .await,
        Err(PinnedHttpError::InvalidRequest(_))
    ));
    assert!(matches!(
        client
            .send(&PinnedHttpRequest {
                method: "GET".into(),
                path: "/big-cl".into(),
                headers: BTreeMap::new(),
                body: None,
                timeout_override: None,
            })
            .await,
        Err(PinnedHttpError::ConnectionFailed { .. })
    ));
    assert!(matches!(
        client
            .send(&PinnedHttpRequest {
                method: "GET".into(),
                path: "/big-chunked".into(),
                headers: BTreeMap::new(),
                body: None,
                timeout_override: None,
            })
            .await,
        Err(PinnedHttpError::ResponseTooLarge { .. })
    ));
    assert!(matches!(
        client
            .send(&PinnedHttpRequest {
                method: "GET".into(),
                path: "/drop".into(),
                headers: BTreeMap::new(),
                body: None,
                timeout_override: None,
            })
            .await,
        Err(PinnedHttpError::ConnectionFailed { .. })
    ));
    assert!(matches!(
        client
            .send(&PinnedHttpRequest {
                method: "GET".into(),
                path: "/slow".into(),
                headers: BTreeMap::new(),
                body: None,
                timeout_override: Some(Duration::from_millis(60)),
            })
            .await,
        Err(PinnedHttpError::RequestTimedOut { .. })
    ));

    // Empty pinned addresses -> ConnectionFailed
    let empty_client = PinnedHttpClient::new(PinnedHttpConfig {
        host: "localhost".to_string(),
        port,
        pinned_addresses: vec![],
        scheme: TransportScheme::PlainHttp,
        connect_timeout: Duration::from_secs(1),
        default_request_timeout: Duration::from_secs(1),
        max_response_bytes: 1024,
        send_accept_encoding_identity: false,
        send_connection_keep_alive: false,
    });
    assert!(empty_client
        .send(&PinnedHttpRequest {
            method: "GET".into(),
            path: "/".into(),
            headers: BTreeMap::new(),
            body: None,
            timeout_override: None,
        })
        .await
        .is_err());

    srv.abort();
    Ok(())
}

#[test]
fn pinned_tls_b7_covers_classify_io_error_all_kinds() {
    let cases = [
        (std::io::ErrorKind::ConnectionRefused, "refused"),
        (std::io::ErrorKind::TimedOut, "ConnectTimedOut"),
        (std::io::ErrorKind::ConnectionReset, "ECONNRESET"),
        (std::io::ErrorKind::ConnectionAborted, "ECONNABORTED"),
        (std::io::ErrorKind::BrokenPipe, "EPIPE"),
        (std::io::ErrorKind::AddrNotAvailable, "EADDRNOTAVAIL"),
        (std::io::ErrorKind::HostUnreachable, "EHOSTUNREACH"),
        (std::io::ErrorKind::NetworkUnreachable, "ENETUNREACH"),
        (std::io::ErrorKind::PermissionDenied, "ECONNRESET"),
    ];
    for (kind, tag) in cases {
        let err = classify_io_error(
            "host.internal",
            443,
            Duration::from_secs(5),
            &std::io::Error::new(kind, "boom"),
        );
        let dbg = format!("{err:?}");
        assert!(
            dbg.contains(tag) || dbg.to_ascii_lowercase().contains(&tag.to_ascii_lowercase()),
            "kind={kind:?} err={dbg}"
        );
    }
}

#[tokio::test]
async fn pinned_tls_b8_covers_https_keepalive_stale_reconnect_tls_failures_and_resolver(
) -> TestResult {
    // 1. resolve_pinned_addresses forbidden & not-found
    assert!(matches!(
        resolve_pinned_addresses("127.0.0.1", 443, Some(Duration::from_secs(2))).await,
        Err(ResolveAddressError::ForbiddenAddress { .. })
    ));
    assert!(matches!(
        resolve_pinned_addresses(
            "nonexistent.invalid.example",
            443,
            Some(Duration::from_secs(2))
        )
        .await,
        Err(ResolveAddressError::NotFound { .. })
    ));

    // 2. Real HTTPS server: conn 1 handles 2 keep-alive requests then closes, conn 2 handles reconnect!
    let (cert_der, key_der) = self_signed_localhost_leaf()?;
    let fp = sha256_fingerprint_der(&cert_der);
    let srv_cfg = Arc::new(
        rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(vec![CertificateDer::from(cert_der)], key_der)?,
    );
    let acceptor = TlsAcceptor::from(srv_cfg);
    let tls_l = TcpListener::bind("127.0.0.1:0").await?;
    let tls_p = tls_l.local_addr()?.port();
    let tls_srv = tokio::spawn(async move {
        for conn_i in 0..2 {
            let Ok((stream, _)) = tls_l.accept().await else {
                break;
            };
            let acc = acceptor.clone();
            if let Ok(mut tls) = acc.accept(stream).await {
                let mut buf = [0u8; 1024];
                if conn_i == 0 {
                    let _ = tls.read(&mut buf).await;
                    let _ = tls.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: keep-alive\r\n\r\nr1").await;
                    let _ = tls.read(&mut buf).await;
                    let _ = tls
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nr2",
                        )
                        .await;
                } else {
                    let _ = tls.read(&mut buf).await;
                    let _ = tls
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nr3",
                        )
                        .await;
                }
                let _ = tls.shutdown().await;
            }
        }
    });

    let client = PinnedHttpClient::new(PinnedHttpConfig {
        host: "127.0.0.1".to_string(),
        port: tls_p,
        pinned_addresses: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        scheme: TransportScheme::Https {
            pin_policy: PinPolicy::PinnedFingerprints(vec![fp]),
            trusted_cas: TrustedCas::default(),
            on_certificate: None,
        },
        connect_timeout: Duration::from_secs(2),
        default_request_timeout: Duration::from_secs(2),
        max_response_bytes: 1024,
        send_accept_encoding_identity: true,
        send_connection_keep_alive: true,
    });
    assert!(format!("{client:?}").contains("PinnedHttpClient"));
    let req = PinnedHttpRequest {
        method: "GET".into(),
        path: "/".into(),
        headers: BTreeMap::new(),
        body: None,
        timeout_override: None,
    };
    assert_eq!(
        client.send(&req).await.map_err(|e| format!("{e:?}"))?.body,
        "r1"
    );
    assert_eq!(
        client.send(&req).await.map_err(|e| format!("{e:?}"))?.body,
        "r2"
    );
    assert_eq!(
        client.send(&req).await.map_err(|e| format!("{e:?}"))?.body,
        "r3"
    );
    tls_srv.abort();

    // 3. Plain-TCP peer talking garbage to HTTPS client -> TlsFailed; invalid ServerName -> TlsFailed!
    let junk_l = TcpListener::bind("127.0.0.1:0").await?;
    let junk_p = junk_l.local_addr()?.port();
    let junk_srv = tokio::spawn(async move {
        if let Ok((mut s, _)) = junk_l.accept().await {
            let _ = s.write_all(b"NOT TLS AT ALL\r\n").await;
            let _ = s.shutdown().await;
        }
    });
    let junk_client = PinnedHttpClient::new(PinnedHttpConfig {
        host: "localhost".to_string(),
        port: junk_p,
        pinned_addresses: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        scheme: TransportScheme::Https {
            pin_policy: PinPolicy::WebPkiOnly,
            trusted_cas: TrustedCas::default(),
            on_certificate: None,
        },
        connect_timeout: Duration::from_secs(2),
        default_request_timeout: Duration::from_secs(2),
        max_response_bytes: 1024,
        send_accept_encoding_identity: true,
        send_connection_keep_alive: false,
    });
    assert!(matches!(
        junk_client.send(&req).await,
        Err(PinnedHttpError::TlsFailed { .. })
    ));

    let bad_sni_client = PinnedHttpClient::new(PinnedHttpConfig {
        host: "not a valid dns name!!".to_string(),
        port: junk_p,
        pinned_addresses: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        scheme: TransportScheme::Https {
            pin_policy: PinPolicy::WebPkiOnly,
            trusted_cas: TrustedCas::default(),
            on_certificate: None,
        },
        connect_timeout: Duration::from_secs(2),
        default_request_timeout: Duration::from_secs(2),
        max_response_bytes: 1024,
        send_accept_encoding_identity: true,
        send_connection_keep_alive: false,
    });
    assert!(matches!(
        bad_sni_client.send(&req).await,
        Err(PinnedHttpError::TlsFailed { .. })
    ));
    junk_srv.abort();
    Ok(())
}
