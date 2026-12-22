use std::fmt;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use async_trait::async_trait;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::*;
use crate::llm::LlmError;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct ScriptedDns(Result<Vec<IpAddr>, String>);

#[async_trait]
impl DnsLookup for ScriptedDns {
    async fn resolve(&self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, LlmError> {
        match &self.0 {
            Ok(ips) => Ok(ips.clone()),
            Err(msg) => Err(LlmError::InvalidConfig(msg.clone())),
        }
    }
}

#[derive(Debug)]
struct NestedIoError {
    source: std::io::Error,
}

impl fmt::Display for NestedIoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "outer transport failure")
    }
}

impl std::error::Error for NestedIoError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

#[tokio::test]
async fn mcp_egress_addresses_redirects_headers_size_limit_and_error_classification() -> TestResult
{
    let default_egress = McpEgress::default();
    assert!(format!("{default_egress:?}").contains("McpEgress"));
    assert_eq!(kilobytes(2048), 2);

    // addresses(): empty host, blocked loopback IP literal, DNS failure (with & without detail),
    // DNS empty (with & without detail), DNS blocked IP (with & without detail)
    assert_eq!(
        default_egress.addresses("", 80).await.err().map(|e| e.kind),
        Some(FailureKind::NotAnMcpServer)
    );
    assert_eq!(
        default_egress
            .addresses("127.0.0.1", 80)
            .await
            .err()
            .map(|e| e.kind),
        Some(FailureKind::AddressNotAllowed)
    );

    for block_private in [false, true] {
        let dns_err = McpEgress {
            block_private,
            dns: Arc::new(ScriptedDns(Err("nxdomain".to_string()))),
            ..McpEgress::default()
        };
        assert_eq!(
            dns_err
                .addresses("bad.example", 443)
                .await
                .err()
                .map(|e| e.kind),
            Some(FailureKind::Unreachable)
        );

        let dns_empty = McpEgress {
            block_private,
            dns: Arc::new(ScriptedDns(Ok(Vec::new()))),
            ..McpEgress::default()
        };
        assert_eq!(
            dns_empty
                .addresses("empty.example", 443)
                .await
                .err()
                .map(|e| e.kind),
            Some(FailureKind::Unreachable)
        );

        let dns_blocked = McpEgress {
            block_private,
            dns: Arc::new(ScriptedDns(Ok(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]))),
            ..McpEgress::default()
        };
        let err = dns_blocked
            .addresses("loop.example", 443)
            .await
            .err()
            .ok_or("expected blocked dns error")?;
        if block_private {
            assert_eq!(err.kind, FailureKind::Unreachable);
        } else {
            assert_eq!(err.kind, FailureKind::AddressNotAllowed);
        }
    }

    // URL validation errors: empty, malformed, non-http scheme
    for bad_url in ["", "not a url", "ftp://example.com/mcp"] {
        assert_eq!(
            default_egress
                .send(reqwest::Method::GET, bad_url, &[], None, 1024)
                .await
                .err()
                .map(|e| e.kind),
            Some(FailureKind::NotAnMcpServer)
        );
    }

    // connection_failure classification
    let refused = connection_failure(&std::io::Error::new(
        std::io::ErrorKind::ConnectionRefused,
        "refused",
    ));
    assert!(refused.message.contains("refused"));
    let reset = connection_failure(&std::io::Error::new(
        std::io::ErrorKind::ConnectionReset,
        "reset",
    ));
    assert!(reset.message.contains("closed"));
    let nested = connection_failure(&NestedIoError {
        source: std::io::Error::other("custom cause"),
    });
    assert!(nested.message.contains("custom cause"));

    // Local TCP server returning: (1) 302 redirect, (2) 200 OK with multiple headers + body,
    // (3) 200 OK exceeding max_bytes
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let server = tokio::spawn(async move {
        for _ in 0..3 {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut buf = [0u8; 1024];
            let n = stream.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let resp = if req.contains("GET /redirect") {
                "HTTP/1.1 302 Found\r\nLocation: https://other.example/\r\nContent-Length: 0\r\n\r\n"
                    .to_string()
            } else if req.contains("POST /big") {
                let payload = "x".repeat(2048);
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{}",
                    payload.len(),
                    payload
                )
            } else {
                "HTTP/1.1 200 OK\r\nX-Custom: one\r\nX-Custom: two\r\nContent-Length: 5\r\n\r\nhello"
                    .to_string()
            };
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });

    let allow_ip = AllowlistEntry::parse("127.0.0.1").ok_or("allowlist")?;
    let local_egress = McpEgress {
        block_private: false,
        allowlist: vec![allow_ip],
        ..McpEgress::default()
    };

    // 1. Redirect refused
    let redir = local_egress
        .send(
            reqwest::Method::GET,
            &format!("http://127.0.0.1:{port}/redirect"),
            &[],
            None,
            1024,
        )
        .await
        .err()
        .ok_or("expected redirect refusal")?;
    assert_eq!(redir.kind, FailureKind::NotAnMcpServer);
    assert_eq!(redir.status, Some(302));

    // 2. Normal 200 OK with headers & body
    let mut ok_ans = local_egress
        .send(
            reqwest::Method::POST,
            &format!("http://127.0.0.1:{port}/ok"),
            &[("X-Req".to_string(), "1".to_string())],
            Some("{}".to_string()),
            1024,
        )
        .await?;
    assert_eq!(ok_ans.status, 200);
    assert_eq!(ok_ans.header("x-custom"), "one, two");
    assert_eq!(ok_ans.text().await?, "hello");

    // 3. Oversized body triggers TooLarge
    let mut big_ans = local_egress
        .send(
            reqwest::Method::POST,
            &format!("http://127.0.0.1:{port}/big"),
            &[],
            None,
            512,
        )
        .await?;
    let too_big = big_ans
        .text()
        .await
        .err()
        .ok_or("expected TooLarge error")?;
    assert_eq!(too_big.kind, FailureKind::TooLarge);

    // 4. resolve_reqwest_proxy: valid http/https proxy, invalid proxy fails closed, bypassed host returns Ok(None)
    let ok_proxies = ou_http_kit::ProxyConfig {
        http_proxy: Some("http://127.0.0.1:8888".to_string()),
        https_proxy: Some("http://127.0.0.1:8889".to_string()),
        all_proxy: None,
        no_proxy: vec!["bypass.example.com".to_string()],
        ..ou_http_kit::ProxyConfig::default()
    };
    let https_url = reqwest::Url::parse("https://api.example.com/mcp")?;
    let http_url = reqwest::Url::parse("http://api.example.com/mcp")?;
    let bypass_url = reqwest::Url::parse("https://bypass.example.com/mcp")?;
    assert!(resolve_reqwest_proxy(&ok_proxies, &https_url)?.is_some());
    assert!(resolve_reqwest_proxy(&ok_proxies, &http_url)?.is_some());
    assert!(resolve_reqwest_proxy(&ok_proxies, &bypass_url)?.is_none());

    let bad_proxies = ou_http_kit::ProxyConfig {
        http_proxy: Some("://bad-proxy".to_string()),
        https_proxy: Some("://bad-proxy".to_string()),
        all_proxy: None,
        no_proxy: Vec::new(),
        ..ou_http_kit::ProxyConfig::default()
    };
    assert!(resolve_reqwest_proxy(&bad_proxies, &https_url).is_err());
    assert!(resolve_reqwest_proxy(&bad_proxies, &http_url).is_err());
    // Unsupported scheme -> None
    let ftp_url = reqwest::Url::parse("ftp://example.com/file")?;
    assert!(resolve_reqwest_proxy(&bad_proxies, &ftp_url)?.is_none());

    // send() with unsupported scheme and invalid proxy fails closed
    let allow_lo =
        ou_http_kit::AllowlistEntry::parse("127.0.0.1").ok_or("expected valid allowlist entry")?;
    let bad_proxy_egress = McpEgress {
        proxies: bad_proxies,
        allowlist: vec![allow_lo],
        ..McpEgress::default()
    };
    assert_eq!(
        bad_proxy_egress
            .send(reqwest::Method::GET, "ftp://example.com/x", &[], None, 512)
            .await
            .err()
            .map(|e| e.kind),
        Some(FailureKind::NotAnMcpServer)
    );
    assert_eq!(
        bad_proxy_egress
            .send(
                reqwest::Method::GET,
                "https://127.0.0.1:1/x",
                &[],
                None,
                512,
            )
            .await
            .err()
            .map(|e| e.kind),
        Some(FailureKind::Unreachable)
    );

    server.abort();
    Ok(())
}
