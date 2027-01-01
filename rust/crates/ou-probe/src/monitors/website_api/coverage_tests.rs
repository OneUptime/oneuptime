use super::*;
use crate::monitors::network::HostResolver;
use async_trait::async_trait;
use ou_tls::testing::{Certificate, Server, Speaks, Wanted};
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

/// `#17558`: a site on the machine that runs the probe's container, by the name that Docker gives
/// this machine, is checked where private addresses may be, and refused with the setting that
/// allows them elsewhere.
#[tokio::test]
async fn a_target_on_the_machine_that_runs_the_containers_is_a_private_one() {
    // Where Docker Desktop has it.
    let address = IpAddr::from([192, 168, 65, 254]);
    let resolver = StaticResolver {
        result: Ok(vec![SocketAddr::new(address, 3000)]),
        delay_ms: 0,
    };
    let check = async |blocks_private: bool| {
        validate_target_host(
            "host.docker.internal",
            3000,
            &SsrfPolicy::egress(blocks_private),
            Some(" HINT"),
            MONITOR_TARGET_LABEL,
            &resolver,
            Duration::from_secs(1),
        )
        .await
    };
    assert_eq!(check(false).await, TargetHostCheck::Allowed(vec![address]));
    let refused = check(true).await;
    assert!(
        matches!(&refused, TargetHostCheck::Refused(why) if why.ends_with(" HINT")),
        "{refused:?}"
    );
}

// ---------------------------------------------------------------------------
// 2. The client's certificate and key
// ---------------------------------------------------------------------------

#[test]
fn a_client_s_key_may_be_encrypted_in_the_old_form_or_the_new() -> TestResult {
    let own = Certificate::self_signed(Wanted::default())?;
    let (certificate, secret) = (own.pem()?, "open sesame");
    let given = |key: &str, passphrase| {
        load_client_identity(Some(&certificate), Some(key), passphrase).map(|own| own.is_some())
    };
    for key in [own.key_pem()?, own.old_key_pem(None)?] {
        assert_eq!(given(&key, None), Ok(true));
    }
    for key in [
        own.old_key_pem(Some(secret))?,
        own.encrypted_key_pem(secret)?,
    ] {
        assert_eq!(given(&key, Some(secret)), Ok(true));
        assert!(given(&key, Some("another")).is_err());
        let needs_it = given(&key, None).err().unwrap_or_default();
        assert!(needs_it.contains("needs its passphrase"), "{needs_it}");
    }
    assert!(given("no key", None).is_err());
    // Both, or none is shown.
    let key = own.key_pem()?;
    for (certificate, key) in [
        (None, None),
        (Some(certificate.as_str()), None),
        (Some(certificate.as_str()), Some(" ")),
        (None, Some(key.as_str())),
    ] {
        assert!(load_client_identity(certificate, key, None)?.is_none());
    }
    assert!(load_client_identity(Some("no certificate"), Some(&key), None).is_err());
    Ok(())
}

// ---------------------------------------------------------------------------
// 3. SSRF IPv4/IPv6 verdict, validate_target_host, proxy/IO/TLS error classification
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct StaticResolver {
    result: Result<Vec<SocketAddr>, String>,
    delay_ms: u64,
}

#[async_trait]
impl HostResolver for StaticResolver {
    async fn lookup(&self, _host: &str, _port: u16) -> Result<Vec<SocketAddr>, std::io::Error> {
        if self.delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(self.delay_ms)).await;
        }
        self.result
            .clone()
            .map_err(|m| std::io::Error::new(ErrorKind::NotFound, m))
    }
}

/// A refused address is told in the words of the other guards, which are held to the same list:
/// ou-http-kit's, which decide, and the browser runner's.
#[test]
fn a_refused_address_is_told_as_every_guard_tells_it() -> TestResult {
    let targets: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../ou-http-kit/tests/fixtures/egress_targets.json"
    ))?;
    for target in targets["addresses"].as_array().ok_or("no addresses")? {
        let address: IpAddr = target["address"].as_str().ok_or("no address")?.parse()?;
        let (always, private) = (target["tier"] == "forbidden", target["tier"] == "private");
        for allow_private in [false, true] {
            let told =
                format_literal_ip_refusal("Target", address, allow_private, Some(" The hint."));
            let expected = (always || private && !allow_private).then(|| {
                let reason = target["reason"].as_str().unwrap_or_default();
                let hint = if private { " The hint." } else { "" };
                format!("Target host {address} is not allowed: {reason}.{hint}")
            });
            assert_eq!(told, expected, "{address} {allow_private}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn ssrf_and_error_classification_cover_all_ipv4_ipv6_proxy_io_and_tls_branches() -> TestResult
{
    // 1. All IPv4 refusal verdicts (forbidden + private)
    for (ip, allow_priv, expected_sub) in [
        ("255.255.255.255", true, "broadcast"),
        ("127.0.0.1", true, "loopback"),
        ("169.254.169.254", true, "link-local"),
        ("100.100.100.200", true, "cloud metadata"),
        ("192.0.0.192", true, "cloud metadata"),
        ("168.63.129.16", true, "cloud platform metadata"),
        ("0.0.0.0", true, "unspecified"),
        ("224.0.0.1", true, "multicast"),
        ("240.0.0.1", true, "reserved"),
        ("10.0.0.1", false, "private network"),
        ("172.16.0.1", false, "private network"),
        ("192.168.1.1", false, "private network"),
        ("100.64.0.1", false, "carrier-grade NAT"),
        ("192.0.0.1", false, "IETF protocol"),
        ("198.18.0.1", false, "benchmarking"),
        ("192.0.2.1", false, "documentation"),
        ("198.51.100.1", false, "documentation"),
        ("203.0.113.1", false, "documentation"),
    ] {
        let addr: Ipv4Addr = ip.parse()?;
        let msg = format_literal_ip_refusal(
            "Monitor target",
            IpAddr::V4(addr),
            allow_priv,
            Some(" HINT"),
        )
        .ok_or_else(|| format!("expected refusal for {ip}"))?;
        assert!(msg.contains(expected_sub), "ip={ip} msg={msg}");
    }
    assert!(ipv4_refusal_verdict(Ipv4Addr::new(8, 8, 8, 8), false).is_none());
    assert!(ipv4_refusal_verdict(Ipv4Addr::new(10, 0, 0, 1), true).is_none());

    // 2. All IPv6 refusal verdicts (mapped, NAT64, unspecified, loopback, metadata, translation, compat, 6to4, Teredo, link-local, multicast, ULA, docs)
    for (ip, allow_priv, expected_sub) in [
        ("::ffff:127.0.0.1", true, "loopback"),
        ("64:ff9b::169.254.169.254", true, "link-local"),
        ("::", true, "unspecified"),
        ("::1", true, "loopback"),
        ("fd00:ec2::254", true, "cloud metadata"),
        ("fd20:ce::254", true, "cloud metadata"),
        ("64:ff9b:1::1", true, "IPv4 translation"),
        ("::ffff:0:1.2.3.4", true, "IPv4 translation"),
        ("::127.0.0.1", true, "loopback"),
        ("2002:7f00:0001::1", true, "loopback"),
        ("2001:0000:7f00:0001:0000:0000:f5ff:fffe", true, "loopback"),
        ("2001:0000:0808:0808:0000:0000:80ff:fffe", true, "loopback"),
        ("fe80::1", true, "link-local"),
        ("ff02::1", true, "multicast"),
        ("fc00::1", false, "private network"),
        ("2001:db8::1", false, "documentation"),
    ] {
        let addr: Ipv6Addr = ip.parse()?;
        let msg = format_literal_ip_refusal(
            "Monitor target",
            IpAddr::V6(addr),
            allow_priv,
            Some(" HINT"),
        )
        .ok_or_else(|| format!("expected refusal for {ip}"))?;
        assert!(msg.contains(expected_sub), "ip={ip} msg={msg}");
    }
    assert!(ipv6_refusal_verdict("2606:4700:4700::1111".parse()?, false).is_none());
    assert!(is_ipv6_destination("2606:4700::1", &[]));
    assert!(is_ipv6_destination(
        "example.com",
        &[IpAddr::V6(Ipv6Addr::LOCALHOST)]
    ));

    // 3. validate_target_host & resolve_and_validate_ssrf
    let policy = SsrfPolicy::default();
    let ok_res = StaticResolver {
        result: Ok(vec![SocketAddr::new(
            IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)),
            443,
        )]),
        delay_ms: 0,
    };
    let priv_res = StaticResolver {
        result: Ok(vec![SocketAddr::new(
            IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5)),
            443,
        )]),
        delay_ms: 0,
    };
    let err_res = StaticResolver {
        result: Err("nx".into()),
        delay_ms: 0,
    };
    let slow_res = StaticResolver {
        result: Ok(vec![]),
        delay_ms: 200,
    };

    assert_eq!(
        validate_target_host(
            "",
            80,
            &policy,
            None,
            MONITOR_TARGET_LABEL,
            &ok_res,
            Duration::from_secs(1)
        )
        .await,
        TargetHostCheck::Unresolved { timed_out: false }
    );
    assert!(matches!(
        validate_target_host(
            "93.184.216.34",
            80,
            &policy,
            None,
            MONITOR_TARGET_LABEL,
            &ok_res,
            Duration::from_secs(1)
        )
        .await,
        TargetHostCheck::Allowed(_)
    ));
    assert!(
        matches!(validate_target_host("10.0.0.1", 80, &policy, Some(" HINT"), MONITOR_TARGET_LABEL, &ok_res, Duration::from_secs(1)).await, TargetHostCheck::Refused(m) if m.contains("HINT"))
    );
    assert!(
        matches!(validate_target_host("app.cluster.local", 80, &policy, Some(" HINT"), MONITOR_TARGET_LABEL, &ok_res, Duration::from_secs(1)).await, TargetHostCheck::Refused(m) if m.contains("HINT"))
    );
    assert!(matches!(
        validate_target_host(
            "example.com",
            443,
            &policy,
            None,
            MONITOR_TARGET_LABEL,
            &ok_res,
            Duration::from_secs(1)
        )
        .await,
        TargetHostCheck::Allowed(_)
    ));
    assert!(
        matches!(validate_target_host("internal.example.com", 443, &policy, Some(" HINT"), MONITOR_TARGET_LABEL, &priv_res, Duration::from_secs(1)).await, TargetHostCheck::Refused(m) if m.contains("HINT"))
    );
    assert_eq!(
        validate_target_host(
            "bad.example.com",
            443,
            &policy,
            None,
            MONITOR_TARGET_LABEL,
            &err_res,
            Duration::from_secs(1)
        )
        .await,
        TargetHostCheck::Unresolved { timed_out: false }
    );
    assert_eq!(
        validate_target_host(
            "slow.example.com",
            443,
            &policy,
            None,
            MONITOR_TARGET_LABEL,
            &slow_res,
            Duration::from_millis(20)
        )
        .await,
        TargetHostCheck::Unresolved { timed_out: true }
    );

    assert!(
        resolve_and_validate_ssrf("not a url", &policy, None, MONITOR_TARGET_LABEL)
            .await
            .is_err()
    );
    assert!(
        resolve_and_validate_ssrf("http://127.0.0.1:80/", &policy, None, MONITOR_TARGET_LABEL)
            .await
            .is_err()
    );
    assert!(resolve_and_validate_ssrf(
        "http://10.0.0.1:80/",
        &policy,
        Some(" HINT"),
        MONITOR_TARGET_LABEL
    )
    .await
    .is_err());

    // 4. read_bounded_bytes over local HTTP server (ok + content-length exceeded + chunked exceeded)
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let srv = tokio::spawn(async move {
        for i in 0..3 {
            if let Ok((mut s, _)) = listener.accept().await {
                let mut b = [0u8; 512];
                let _ = s.read(&mut b).await;
                let resp = match i {
                    0 => "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello".to_string(),
                    1 => "HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\n".to_string(),
                    _ => "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n14\r\n12345678901234567890\r\n0\r\n\r\n".to_string(),
                };
                let _ = s.write_all(resp.as_bytes()).await;
                let _ = s.shutdown().await;
            }
        }
    });
    let http_client = reqwest::Client::new();
    let r0 = http_client
        .get(format!("http://127.0.0.1:{port}/0"))
        .send()
        .await?;
    assert_eq!(
        read_bounded_bytes(r0, 10).await.ok().map(|b| b.len()),
        Some(5)
    );
    let r1 = http_client
        .get(format!("http://127.0.0.1:{port}/1"))
        .send()
        .await?;
    assert_eq!(
        read_bounded_bytes(r1, 10)
            .await
            .err()
            .and_then(|e| e.error_code),
        Some(RESPONSE_TOO_LARGE.to_string())
    );
    let r2 = http_client
        .get(format!("http://127.0.0.1:{port}/2"))
        .send()
        .await?;
    assert_eq!(
        read_bounded_bytes(r2, 10)
            .await
            .err()
            .and_then(|e| e.error_code),
        Some(RESPONSE_TOO_LARGE.to_string())
    );
    let _ = srv.await;

    // 5. Proxy tunnel refusals, probe network failures, IO errors, error text!
    assert!(
        format_proxy_tunnel_refusal("h:443", Some("HTTP/1.1 407"), Some(407)).contains("user name")
    );
    assert!(format_proxy_tunnel_refusal("h:443", Some("HTTP/1.1 403"), Some(403)).contains("403"));
    assert!(format_proxy_tunnel_refusal("h:443", None, None).contains("h:443"));

    for kind in [
        ProbeNetworkFailureKind::NoSourceAddress,
        ProbeNetworkFailureKind::AddressFamilyNotSupported,
        ProbeNetworkFailureKind::NetworkUnreachable,
    ] {
        for ipv6 in [false, true] {
            let (cause, det) = classify_probe_network_failure(kind, "h", ipv6, "connect err.");
            assert!(!cause.is_empty());
            assert!(det.error_code.is_some());
        }
    }
    for io_err in [
        std::io::Error::from(ErrorKind::AddrNotAvailable),
        std::io::Error::from(ErrorKind::NetworkUnreachable),
        std::io::Error::from_raw_os_error(97),
        std::io::Error::other("cannot assign requested address"),
        std::io::Error::other("address family not supported"),
        std::io::Error::other("network is unreachable"),
        std::io::Error::from(ErrorKind::ConnectionRefused),
        std::io::Error::from(ErrorKind::ConnectionReset),
        std::io::Error::from(ErrorKind::ConnectionAborted),
        std::io::Error::from(ErrorKind::HostUnreachable),
        std::io::Error::from(ErrorKind::TimedOut),
        std::io::Error::from(ErrorKind::UnexpectedEof),
    ] {
        let f = classify_io_error(&io_err, "example.com", true, Some(443));
        assert!(!f.failure_cause.is_empty());
    }
    for text in [
        "network error",
        "timeout exceeded",
        "request aborted",
        "canceled",
        "connection refused",
        "connection reset",
        "connection closed",
        "connection failed",
        "getaddrinfo ENOTFOUND x",
        "ECONNABORTED",
        "certificate has been revoked",
        "certificate has expired",
        "self-signed certificate",
        "certificate signed by unknown authority",
        "tls handshake corruptmessage",
        "host unreachable",
        "network unreachable",
        "something completely novel",
    ] {
        let f = classify_error_text(text, false);
        assert!(!f.failure_cause.is_empty());
    }

    Ok(())
}

#[tokio::test]
async fn a_self_signed_server_is_taken_where_the_step_says_so() -> TestResult {
    let own = Certificate::self_signed(Wanted::default())?;
    let answer = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
    let server = Server::answering(Speaks::Tls13.server(&own, None)?, answer).await?;
    let get = |allow_self_signed| {
        let tls = HopTls {
            allow_self_signed,
            ..HopTls::default()
        };
        let url = format!("https://localhost:{}/", server.port());
        async move {
            let client = Client::builder()
                .use_preconfigured_tls(tls.connector(&TrustedCas::default())?)
                .build()?;
            Ok::<_, crate::test_support::BoxError>(client.get(url).send().await)
        }
    };
    let error = get(false).await?.err().ok_or("it was taken")?;
    let failure = classify_reqwest_error(&error, "localhost", false, Duration::from_secs(5));
    assert_eq!(failure.error_code.as_deref(), Some("SELF_SIGNED_CERT"));
    assert_eq!(get(true).await??.status(), StatusCode::OK);
    Ok(())
}
