use super::*;
use crate::monitors::dns_domain::domain_lookup::{
    month_name_to_number, parse_whois_domain_status_line, rdap_bootstrap_cache,
    resolve_rdap_service_urls,
};
use crate::monitors::dns_domain::whois::{
    extract_whois_referral, query_whois_with_referrals_with_resolver,
    resolve_whois_server_with_resolver, whois_has_registration_data, whois_is_not_registered,
    WhoisPortPolicy,
};
use crate::monitors::network::HostResolver;
use crate::outbound_proxy::ProbeProxy;
use crate::trusted_ca::TrustedCas;
use async_trait::async_trait;
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use serde_json::json;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

fn allow_loopback_policy() -> SsrfPolicy {
    SsrfPolicy {
        allow_private_networks: true,
        allowlist: ["127.0.0.1", "localhost"]
            .into_iter()
            .filter_map(AllowlistEntry::parse)
            .collect(),
        ..Default::default()
    }
}

#[derive(Debug)]
struct MockDnsHostResolver(Result<Vec<SocketAddr>, String>);

#[async_trait]
impl HostResolver for MockDnsHostResolver {
    async fn lookup(&self, _host: &str, _port: u16) -> Result<Vec<SocketAddr>, std::io::Error> {
        self.0
            .clone()
            .map_err(|m| std::io::Error::new(std::io::ErrorKind::NotFound, m))
    }
}

// ---------------------------------------------------------------------------
// 1. Domain normalization, status parsing, date formats, RDAP & WHOIS parsers
// ---------------------------------------------------------------------------

#[test]
fn domain_parsers_cover_normalization_statuses_dates_rdap_and_whois() -> TestResult {
    // normalize_domain & is_valid_domain
    assert_eq!(
        normalize_domain("  HTTPS://user:pass@Example.COM:443/path?a=1#frag  "),
        "example.com"
    );
    assert_eq!(normalize_domain("example.com..."), "example.com");
    assert_eq!(normalize_domain("münchen.de"), "xn--mnchen-3ya.de");
    assert_eq!(normalize_domain("   "), "");

    assert!(is_valid_domain("example.com"));
    assert!(!is_valid_domain(""));
    assert!(!is_valid_domain("singlelabel"));
    assert!(!is_valid_domain("-bad.com"));
    assert!(!is_valid_domain("bad-.com"));
    assert!(!is_valid_domain("1.2.3.4"));
    assert!(!is_valid_domain(&format!("{}.com", "a".repeat(250))));
    assert_eq!(
        domain_suffix_candidates("a.b.example.com"),
        vec!["a.b.example.com", "b.example.com", "example.com", "com"]
    );

    // Status normalization & WHOIS status lines
    assert_eq!(
        normalize_domain_status("client transfer prohibited"),
        "clientTransferProhibited"
    );
    assert_eq!(
        normalize_domain_status(
            "clientDeleteProhibited https://icann.org/epp#clientDeleteProhibited"
        ),
        "clientDeleteProhibited"
    );
    assert_eq!(normalize_domain_status(""), "");
    let ee_statuses = parse_whois_domain_status_line(
        "ok (paid and in zone), client transfer prohibited https://icann.org/epp#clientTransferProhibited; [delete candidate]",
    );
    assert!(ee_statuses.contains(&"ok".to_string()));
    assert!(ee_statuses.contains(&"paidAndInZone".to_string()));
    assert!(ee_statuses.contains(&"clientTransferProhibited".to_string()));
    assert!(ee_statuses.contains(&"deleteCandidate".to_string()));

    // All normalize_domain_date registry formats!
    for sample in [
        "2027-02-14T12:30:00Z",
        "Sun, 14 Feb 2027 00:00:00 GMT",
        "2027-02-14 12:30:00 +0000",
        "2027-02-14 12:30:00 UTC",
        "2027-02-14 12:30 GMT",
        "2027.02.14 12:30:00",
        "2027/02/14 12:30:00",
        "14-Feb-2027 12:30:00",
        "14-February-2027",
        "14 Feb 2027",
        "Feb 14 2027",
        "19960424 #7137",
        "16-11-2035",
        "31.8.2027 00:00:00",
        "14/02/2027 12:30",
        "14-Mar-2027 01:02:03",
        "14-Apr-2027",
        "14-May-2027",
        "14-Jun-2027",
        "14-Jul-2027",
        "14-Aug-2027",
        "14-Sep-2027",
        "14-Oct-2027",
        "14-Nov-2027",
        "14-Dec-2027",
        "14-Jan-2027",
    ] {
        assert!(
            normalize_domain_date(sample).is_some(),
            "failed to parse date: {sample}"
        );
    }
    assert!(normalize_domain_date("").is_none());
    assert!(normalize_domain_date("not-a-date").is_none());

    // parse_rdap_bootstrap_document
    let boot = parse_rdap_bootstrap_document(&json!({
        "services": [
            [["com", "net"], ["https://rdap.verisign.com/com/v1"]],
            [["org"], ["http://insecure.ignored", "https://rdap.publicinterestregistry.org/rdap/"]]
        ]
    }));
    assert_eq!(
        boot.get("com").and_then(|v| v.first()).map(String::as_str),
        Some("https://rdap.verisign.com/com/v1/")
    );

    // parse_rdap_json
    let rdap = parse_rdap_json(
        "example.com",
        &json!({
            "ldhName": "EXAMPLE.COM",
            "status": ["client transfer prohibited", "active"],
            "events": [
                {"eventAction": "registration", "eventDate": "2020-01-01T00:00:00Z"},
                {"eventAction": "last changed", "eventDate": "2025-01-01T00:00:00Z"},
                {"eventAction": "expiration", "eventDate": "2028-01-01T00:00:00Z"}
            ],
            "nameservers": [{"ldhName": "NS1.EXAMPLE.COM."}, {"ldhName": "NS2.EXAMPLE.COM"}],
            "secureDNS": {"delegationSigned": true},
            "entities": [{
                "roles": ["registrar"],
                "vcardArray": ["vcard", [["fn", {}, "text", "Example Registrar Inc."]]],
                "links": [{"rel": "about", "href": "https://registrar.example"}]
            }]
        }),
        42.0,
    );
    assert!(rdap.is_online);
    assert_eq!(rdap.registrar.as_deref(), Some("Example Registrar Inc."));
    assert_eq!(rdap.dnssec.as_deref(), Some("signedDelegation"));
    assert_eq!(rdap.name_servers.as_ref().map(Vec::len), Some(2));
    assert!(whois_has_registration_data(&rdap));
    assert!(!whois_is_not_registered(&rdap));

    // parse_whois_text (registered + not registered + referral extraction)
    let whois_raw = "\
% comment
Domain Name: EXAMPLE.COM
Registrar: Example Registrar LLC
Registrar URL: https://registrar.example
Creation Date: 2020-01-01T00:00:00Z
Updated Date: 2025-01-01T00:00:00Z
Registry Expiry Date: 2028-01-01T00:00:00Z
Name Server: NS1.EXAMPLE.COM
Name Server: NS2.EXAMPLE.COM
DNSSEC: unsigned
Domain Status: clientTransferProhibited https://icann.org/epp#clientTransferProhibited
Registrar WHOIS Server: whois.registrar.example
";
    let wrec = parse_whois_text("example.com", whois_raw, 15.0);
    assert!(wrec.is_online);
    assert_eq!(wrec.registrar.as_deref(), Some("Example Registrar LLC"));
    assert_eq!(
        extract_whois_referral(whois_raw).as_deref(),
        Some("whois.registrar.example")
    );

    let unreg = parse_whois_text("free.example", "Status: free\n", 5.0);
    assert!(whois_is_not_registered(&unreg));
    Ok(())
}

// ---------------------------------------------------------------------------
// 2. Live local HTTP RDAP + Bootstrap + TCP WHOIS referrals driving lookup_domain
// ---------------------------------------------------------------------------

#[tokio::test]
async fn live_rdap_bootstrap_redirects_whois_referrals_and_fallback_cover_all_paths() -> TestResult
{
    // 1. Spawn local WHOIS Hop 2 (final authoritative answer) and Hop 1 (referral to Hop 2)
    let w2_l = TcpListener::bind("127.0.0.1:0").await?;
    let w2_p = w2_l.local_addr()?.port();
    let w2_srv = tokio::spawn(async move {
        for _ in 0..4 {
            if let Ok((mut s, _)) = w2_l.accept().await {
                let mut b = [0u8; 256];
                let _ = s.read(&mut b).await;
                let body = "Domain Name: example.io\r\nRegistrar: Local WHOIS Reg\r\nRegistry Expiry Date: 2029-01-01T00:00:00Z\r\nDomain Status: ok\r\n";
                let _ = s.write_all(body.as_bytes()).await;
                let _ = s.shutdown().await;
            }
        }
    });

    let w1_l = TcpListener::bind("127.0.0.1:0").await?;
    let w1_p = w1_l.local_addr()?.port();
    let w1_srv = tokio::spawn(async move {
        for _ in 0..4 {
            if let Ok((mut s, _)) = w1_l.accept().await {
                let mut b = [0u8; 256];
                let _ = s.read(&mut b).await;
                let resp = format!("refer: 127.0.0.1:{w2_p}\r\n");
                let _ = s.write_all(resp.as_bytes()).await;
                let _ = s.shutdown().await;
            }
        }
    });

    // 2. Spawn local HTTP server serving RDAP bootstrap, 302 redirect, 200 RDAP JSON, 404, 500, redirect loop!
    let http_l = TcpListener::bind("127.0.0.1:0").await?;
    let http_p = http_l.local_addr()?.port();
    let http_srv = tokio::spawn(async move {
        for _ in 0..20 {
            let Ok((mut s, _)) = http_l.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req_str = String::from_utf8_lossy(&buf[..n]);
                let path = req_str
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let resp = if path == "/dns.json" {
                    let body = json!({
                        "services": [
                            [["com"], [format!("http://127.0.0.1:{http_p}/rdap/")]],
                            [["fail500"], [format!("http://127.0.0.1:{http_p}/err500/")]],
                            [["redir"], [format!("http://127.0.0.1:{http_p}/loop/")]]
                        ]
                    })
                    .to_string();
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                } else if path == "/rdap/domain/found.com" {
                    "HTTP/1.1 302 Found\r\nLocation: /rdap/final/found.com\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
                } else if path == "/rdap/final/found.com" {
                    let body = json!({
                        "ldhName": "found.com",
                        "status": ["active"],
                        "events": [{"eventAction": "expiration", "eventDate": "2029-05-01T00:00:00Z"}]
                    })
                    .to_string();
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                } else if path == "/rdap/domain/missing.com" {
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}"
                        .to_string()
                } else if path.starts_with("/err500/") {
                    "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 3\r\nConnection: close\r\n\r\nerr".to_string()
                } else if path.starts_with("/loop/") {
                    format!("HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{http_p}/loop/next\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                } else {
                    "HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nnotjson"
                        .to_string()
                };
                let _ = s.write_all(resp.as_bytes()).await;
                let _ = s.shutdown().await;
            });
        }
    });

    let cas = TrustedCas::default();
    let proxy = ProbeProxy::default();
    let policy = allow_loopback_policy();
    let boot_url = format!("http://127.0.0.1:{http_p}/dns.json");
    let whois_spec = format!("127.0.0.1:{w1_p}");
    let mut egress = RdapEgress::new(
        &cas,
        &proxy,
        &policy,
        None,
        Some(&whois_spec),
        Some(&boot_url),
    );
    egress.whois_port_policy = WhoisPortPolicy::AllowEphemeralAll;

    // Auto: RDAP bootstrap -> 302 redirect -> 200 OK
    let found = lookup_domain(
        "found.com",
        None,
        Duration::from_secs(3),
        0,
        DomainLookupMethod::Auto,
        None,
        egress,
    )
    .await
    .ok_or("expected response")?;
    assert!(found.is_online);

    // Auto: Authoritative RDAP 404 -> does NOT fall back to WHOIS
    let missing = lookup_domain(
        "missing.com",
        None,
        Duration::from_secs(3),
        0,
        DomainLookupMethod::Auto,
        None,
        egress,
    )
    .await
    .ok_or("expected response")?;
    assert!(!missing.is_online);
    assert!(missing.failure_cause.contains("404"));

    // Auto: Unsupported TLD (.io not in bootstrap) -> falls back to WHOIS 2-hop referral -> ONLINE!
    let io_fallback = lookup_domain(
        "example.io",
        None,
        Duration::from_secs(3),
        0,
        DomainLookupMethod::Auto,
        None,
        egress,
    )
    .await
    .ok_or("expected response")?;
    assert!(io_fallback.is_online);
    assert_eq!(io_fallback.registrar.as_deref(), Some("Local WHOIS Reg"));

    // Rdap-only on unsupported TLD -> fails with unsupported TLD message
    let io_rdap_only = lookup_domain(
        "example.io",
        None,
        Duration::from_secs(3),
        0,
        DomainLookupMethod::Rdap,
        None,
        egress,
    )
    .await
    .ok_or("expected response")?;
    assert!(!io_rdap_only.is_online);
    assert!(io_rdap_only
        .failure_cause
        .contains("No RDAP service is published for .io"));

    // Auto: RDAP 500 transient error -> falls back to WHOIS -> ONLINE!
    let transient_fb = lookup_domain(
        "site.fail500",
        None,
        Duration::from_secs(3),
        0,
        DomainLookupMethod::Auto,
        None,
        egress,
    )
    .await
    .ok_or("expected response")?;
    assert!(transient_fb.is_online);

    // Rdap redirect loop -> exceeds RDAP_MAX_REDIRECTS (never retried!)
    let loop_res = lookup_domain(
        "site.redir",
        None,
        Duration::from_secs(3),
        1,
        DomainLookupMethod::Rdap,
        None,
        egress,
    )
    .await
    .ok_or("expected response")?;
    assert!(!loop_res.is_online);
    assert!(loop_res.failure_cause.contains("redirects"));

    // Rdap invalid JSON via override URL
    let bad_json_url = format!("http://127.0.0.1:{http_p}/badjson");
    let bad_json_res = lookup_domain(
        "x.com",
        Some(&bad_json_url),
        Duration::from_secs(3),
        0,
        DomainLookupMethod::Rdap,
        None,
        egress,
    )
    .await
    .ok_or("expected response")?;
    assert!(!bad_json_res.is_online);
    assert!(bad_json_res.failure_cause.contains("invalid JSON"));

    // Whois direct mode with 2-hop referral
    let whois_only = lookup_domain(
        "example.io",
        None,
        Duration::from_secs(3),
        0,
        DomainLookupMethod::Whois,
        None,
        egress,
    )
    .await
    .ok_or("expected response")?;
    assert!(whois_only.is_online);

    // Whois port-43 enforcement & resolver error paths
    let strict_policy = SsrfPolicy::default();
    let mock_res = MockDnsHostResolver(Err("nx".into()));
    assert!(resolve_whois_server_with_resolver(
        "",
        Duration::from_secs(1),
        &strict_policy,
        None,
        false,
        &mock_res
    )
    .await
    .is_err());
    assert!(resolve_whois_server_with_resolver(
        "whois.example:4343",
        Duration::from_secs(1),
        &strict_policy,
        None,
        false,
        &mock_res
    )
    .await
    .is_err());
    assert!(resolve_whois_server_with_resolver(
        "127.0.0.1:43",
        Duration::from_secs(1),
        &strict_policy,
        None,
        false,
        &mock_res
    )
    .await
    .is_err());
    assert!(resolve_whois_server_with_resolver(
        "whois.example:43",
        Duration::from_secs(1),
        &strict_policy,
        None,
        false,
        &mock_res
    )
    .await
    .is_err());
    assert!(resolve_whois_server_with_resolver(
        "whois.example:notaport",
        Duration::from_secs(1),
        &strict_policy,
        None,
        false,
        &mock_res
    )
    .await
    .is_err());
    assert!(resolve_whois_server_with_resolver(
        ":43",
        Duration::from_secs(1),
        &strict_policy,
        None,
        false,
        &mock_res
    )
    .await
    .is_err());
    assert!(resolve_whois_server_with_resolver(
        "bad/host",
        Duration::from_secs(1),
        &strict_policy,
        None,
        false,
        &mock_res
    )
    .await
    .is_err());

    http_srv.abort();
    w1_srv.abort();
    w2_srv.abort();
    Ok(())
}

#[tokio::test]
async fn domain_lookup_d4_covers_whois_timeouts_not_registered_empty_data_and_months() -> TestResult
{
    // 1. All 12 month abbreviations in WHOIS dates + month_name_to_number
    for (idx, (mon, exp)) in [
        ("Jan", "-01-"),
        ("Feb", "-02-"),
        ("Mar", "-03-"),
        ("Apr", "-04-"),
        ("May", "-05-"),
        ("Jun", "-06-"),
        ("Jul", "-07-"),
        ("Aug", "-08-"),
        ("Sep", "-09-"),
        ("Oct", "-10-"),
        ("Nov", "-11-"),
        ("Dec", "-12-"),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(month_name_to_number(mon), Some((idx + 1) as u32));
        let parsed = normalize_domain_date(&format!("15-{mon}-2028")).ok_or("expected date")?;
        assert!(parsed.contains(exp), "month {mon} -> {parsed}");
    }
    assert_eq!(month_name_to_number("Xxx"), None);
    assert!(normalize_domain_date("15-Xxx-2028").is_none());

    // 2. WHOIS server scenarios:
    // (a) Not registered domain -> non-retryable error
    // (b) Answer with no registration data -> retryable error
    // (c) Silent server -> read timeout
    // (d) Refused port -> connect failed
    let mode = Arc::new(parking_lot::Mutex::new("not_reg".to_string()));
    let mode_c = Arc::clone(&mode);
    let wl = TcpListener::bind("127.0.0.1:0").await?;
    let wp = wl.local_addr()?.port();
    let w_srv = tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = wl.accept().await else {
                break;
            };
            let m = mode_c.lock().clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 512];
                let _ = s.read(&mut buf).await;
                match m.as_str() {
                    "not_reg" => {
                        let _ = s
                            .write_all(b"Domain Status: free\r\nNo match for domain.\r\n")
                            .await;
                    }
                    "empty" => {
                        let _ = s.write_all(b"% Rate limit notice only\r\n").await;
                    }
                    "timeout" => {
                        tokio::time::sleep(Duration::from_secs(2)).await;
                    }
                    _ => {}
                }
                let _ = s.shutdown().await;
            });
        }
    });

    // IANA, which names the server above as the registry's.
    let iana = TcpListener::bind("127.0.0.1:0").await?;
    let iana_spec = iana.local_addr()?.to_string();
    let iana_srv = tokio::spawn(async move {
        while let Ok((mut s, _)) = iana.accept().await {
            let mut buf = [0u8; 512];
            let _ = s.read(&mut buf).await;
            let _ = s
                .write_all(format!("refer: 127.0.0.1:{wp}\r\n").as_bytes())
                .await;
            let _ = s.shutdown().await;
        }
    });

    let policy = allow_loopback_policy();
    let res = MockDnsHostResolver(Ok(vec![format!("127.0.0.1:{wp}").parse()?]));
    let nr_err = query_whois_with_referrals_with_resolver(
        "free.example",
        &iana_spec,
        Duration::from_secs(2),
        &policy,
        None,
        WhoisPortPolicy::AllowEphemeralAll,
        &res,
    )
    .await
    .err()
    .ok_or("expected not registered error")?;
    assert!(!nr_err.is_retryable);
    assert!(nr_err.message.contains("not registered"));

    *mode.lock() = "empty".to_string();
    let empty_err = query_whois_with_referrals_with_resolver(
        "nodata.example",
        &iana_spec,
        Duration::from_secs(2),
        &policy,
        None,
        WhoisPortPolicy::AllowEphemeralAll,
        &res,
    )
    .await
    .err()
    .ok_or("expected empty data error")?;
    assert!(empty_err.is_retryable);
    assert!(empty_err.message.contains("without any registration data"));

    *mode.lock() = "timeout".to_string();
    let to_err = query_whois_with_referrals_with_resolver(
        "slow.example",
        &iana_spec,
        Duration::from_millis(120),
        &policy,
        None,
        WhoisPortPolicy::AllowEphemeralAll,
        &res,
    )
    .await
    .err()
    .ok_or("expected read timeout")?;
    assert!(to_err.is_timeout);

    // Closed port with 2 addresses -> multi-attempt connect failed description!
    let closed_l = TcpListener::bind("127.0.0.1:0").await?;
    let closed_p = closed_l.local_addr()?.port();
    drop(closed_l);
    let multi_res = MockDnsHostResolver(Ok(vec![
        format!("127.0.0.1:{closed_p}").parse()?,
        format!("127.0.0.1:{closed_p}").parse()?,
    ]));
    let conn_err = query_whois_with_referrals_with_resolver(
        "closed.example",
        &format!("127.0.0.1:{closed_p}"),
        Duration::from_secs(2),
        &policy,
        None,
        WhoisPortPolicy::AllowEphemeralInitial,
        &multi_res,
    )
    .await
    .err()
    .ok_or("expected connect failed")?;
    assert!(conn_err.message.contains("WHOIS connect failed"));

    // 3. RDAP bootstrap failure caching & lookup_in_bootstrap_registry
    let bad_boot_l = TcpListener::bind("127.0.0.1:0").await?;
    let bad_boot_p = bad_boot_l.local_addr()?.port();
    let bad_boot_srv = tokio::spawn(async move {
        if let Ok((mut s, _)) = bad_boot_l.accept().await {
            let mut buf = [0u8; 512];
            let _ = s.read(&mut buf).await;
            let _ = s.write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
            let _ = s.shutdown().await;
        }
    });
    let boot_url = format!("http://127.0.0.1:{bad_boot_p}/dns.json");
    let cas = TrustedCas::default();
    let proxy = ProbeProxy::default();
    let _r1 = resolve_rdap_service_urls(
        "cached-fail.example",
        &boot_url,
        Duration::from_millis(500),
        &cas,
        &proxy,
        &policy,
        None,
    )
    .await;
    assert!(rdap_bootstrap_cache().lock().contains_key(&boot_url));
    // Second call immediately serves cached failure without network!
    let _r2 = resolve_rdap_service_urls(
        "cached-fail.example",
        &boot_url,
        Duration::from_millis(500),
        &cas,
        &proxy,
        &policy,
        None,
    )
    .await;

    w_srv.abort();
    iana_srv.abort();
    bad_boot_srv.abort();
    Ok(())
}
