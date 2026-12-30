//! Guarded HTTP transport for a project's MCP server, delegating to the shared
//! `ou_runbook::mcp_http::McpEgress` implementation.

use std::fmt;
use std::net::IpAddr;
use std::sync::Arc;

use async_trait::async_trait;
use ou_http_kit::{AllowlistEntry, ProxyConfig, TrustRoots};
#[cfg(test)]
pub(crate) use ou_runbook::mcp_http::{
    connection_failure, resolve_reqwest_proxy, Answer, FailureKind,
};
pub(crate) use ou_runbook::mcp_http::{
    kilobytes, McpDnsLookup, McpEgress as SharedMcpEgress, SERVER_TARGET_LABEL,
};

#[cfg(test)]
use super::error::McpError;
use crate::llm::{DnsLookup, SystemDnsLookup};

/// Adapts `ou-ai`'s [`DnsLookup`] trait to the shared [`McpDnsLookup`] trait.
#[derive(Debug)]
struct LlmDnsAdapter(Arc<dyn DnsLookup>);

#[async_trait]
impl McpDnsLookup for LlmDnsAdapter {
    async fn resolve(&self, host: &str, port: u16) -> Result<Vec<IpAddr>, String> {
        self.0
            .resolve(host, port)
            .await
            .map_err(|err| err.to_string())
    }
}

/// Where OneUptime's requests to a project's MCP servers may go: the deployment's egress
/// settings (`DataSourceEgressGuard`).
#[derive(Clone)]
pub struct McpEgress {
    /// Whether private network addresses are refused as well
    /// (`shouldBlockPrivateAddresses`: `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`, or OneUptime
    /// Cloud's `BILLING_ENABLED`). Loopback, link-local and cloud metadata addresses are
    /// always refused.
    pub block_private: bool,
    /// Addresses let through whatever they are: set only by code (tests reaching a server on
    /// this machine), never from the environment.
    pub allowlist: Vec<AllowlistEntry>,
    /// The outbound proxy the server's environment names.
    pub proxies: ProxyConfig,
    /// The certificates an HTTPS server's must chain to: the server's.
    pub trust_roots: TrustRoots,
    /// How a host name is looked up.
    pub dns: Arc<dyn DnsLookup>,
}

impl fmt::Debug for McpEgress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpEgress")
            .field("block_private", &self.block_private)
            .field("allowlist", &self.allowlist)
            .field("proxies", &self.proxies)
            .finish_non_exhaustive()
    }
}

impl Default for McpEgress {
    /// Node's settings with none set: private addresses reachable, no outbound proxy, the
    /// process's certificates, the system's resolver.
    fn default() -> Self {
        Self {
            block_private: false,
            allowlist: Vec::new(),
            proxies: ProxyConfig::default(),
            trust_roots: TrustRoots::of_process(),
            dns: Arc::new(SystemDnsLookup),
        }
    }
}

impl McpEgress {
    /// Converts server egress settings into the shared [`SharedMcpEgress`] transport.
    pub(crate) fn to_shared(&self) -> SharedMcpEgress {
        SharedMcpEgress {
            target_label: SERVER_TARGET_LABEL,
            block_private: self.block_private,
            include_detail: !self.block_private,
            allowlist: self.allowlist.clone(),
            proxies: self.proxies.clone(),
            trust_roots: self.trust_roots.clone(),
            dns: Arc::new(LlmDnsAdapter(Arc::clone(&self.dns))),
        }
    }

    /// Node's `assertHostnameAllowed`: the addresses `host` may be reached at, all of them
    /// allowed.
    #[cfg(test)]
    pub(crate) async fn addresses(&self, host: &str, port: u16) -> Result<Vec<IpAddr>, McpError> {
        self.to_shared().addresses(host, port).await
    }

    /// Node's `GuardedMcpHttpTransport.send`: delegates directly to the shared MCP egress client.
    #[cfg(test)]
    pub(crate) async fn send(
        &self,
        method: reqwest::Method,
        url: &str,
        headers: &[(String, String)],
        body: Option<String>,
        max_bytes: usize,
    ) -> Result<Answer, McpError> {
        self.to_shared()
            .send(method, url, headers, body, max_bytes)
            .await
    }
}

#[cfg(test)]
#[path = "egress_coverage_tests.rs"]
mod coverage_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use std::error::Error as StdError;
    use std::net::Ipv4Addr;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;

    #[derive(Debug)]
    struct FixedDns(Vec<IpAddr>);

    #[async_trait]
    impl DnsLookup for FixedDns {
        async fn resolve(
            &self,
            _host: &str,
            _port: u16,
        ) -> Result<Vec<IpAddr>, crate::llm::LlmError> {
            Ok(self.0.clone())
        }
    }

    /// Regression for #16413: an invalid or unsupported outbound proxy URL MUST fail closed
    /// and NEVER fall back to dialing the destination server directly.
    #[tokio::test]
    async fn invalid_proxy_url_fails_closed_without_direct_dial() -> Result<(), Box<dyn StdError>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_bg = Arc::clone(&hits);
        let server = tokio::spawn(async move {
            while let Ok((_stream, _)) = listener.accept().await {
                hits_bg.fetch_add(1, Ordering::SeqCst);
            }
        });

        let allow_host =
            AllowlistEntry::parse("mcp.example.test").ok_or("failed to parse host allowlist")?;
        let allow_ip =
            AllowlistEntry::parse("127.0.0.1").ok_or("failed to parse loopback allowlist")?;
        let dns: Arc<dyn DnsLookup> = Arc::new(FixedDns(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]));

        for bad_proxy in ["://invalid proxy url", "ftp://proxy.internal:21", "http://"] {
            let egress = McpEgress {
                block_private: false,
                allowlist: vec![allow_host.clone(), allow_ip.clone()],
                proxies: ProxyConfig {
                    http_proxy: Some(bad_proxy.to_string()),
                    ..ProxyConfig::default()
                },
                dns: Arc::clone(&dns),
                ..McpEgress::default()
            };

            let result = egress
                .send(
                    reqwest::Method::GET,
                    &format!("http://mcp.example.test:{}/mcp", addr.port()),
                    &[],
                    None,
                    1024,
                )
                .await;

            let err = match result {
                Ok(_) => {
                    server.abort();
                    return Err(format!("expected bad proxy '{bad_proxy}' to fail closed").into());
                }
                Err(err) => err,
            };
            assert_eq!(err.kind, FailureKind::Unreachable, "bad_proxy={bad_proxy}");
            assert!(
                err.message.to_ascii_lowercase().contains("proxy"),
                "error should mention proxy failure for '{bad_proxy}': {}",
                err.message
            );
        }

        server.abort();
        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "egress must never dial the target directly when proxy config is invalid"
        );
        Ok(())
    }

    #[tokio::test]
    async fn send_refuses_empty_invalid_non_http_and_redirect_urls(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let egress = McpEgress::default();
        for (bad_url, expected) in [
            ("", "URL is required"),
            ("not a url", "Invalid"),
            ("ftp://mcp.example.test/mcp", "must use http or https"),
        ] {
            let err = egress
                .send(reqwest::Method::GET, bad_url, &[], None, 1024)
                .await
                .err()
                .ok_or("expected URL refusal")?;
            assert_eq!(err.kind, FailureKind::NotAnMcpServer);
            assert!(
                err.message.contains(expected),
                "{}: {}",
                bad_url,
                err.message
            );
        }

        // Redirects (3xx) must be refused instead of followed.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let redirect_server = tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let _ = stream
                    .write_all(b"HTTP/1.1 302 Found\r\nLocation: http://169.254.169.254/\r\nContent-Length: 0\r\n\r\n")
                    .await;
            }
        });
        let allow_ip =
            AllowlistEntry::parse("127.0.0.1").ok_or("failed to parse loopback allowlist")?;
        let open_egress = McpEgress {
            block_private: false,
            allowlist: vec![allow_ip],
            ..McpEgress::default()
        };
        let err = open_egress
            .send(
                reqwest::Method::POST,
                &format!("http://127.0.0.1:{}/mcp", addr.port()),
                &[("X-Test".to_string(), "1".to_string())],
                Some("{}".to_string()),
                1024,
            )
            .await
            .err()
            .ok_or("expected redirect refusal")?;
        redirect_server.abort();
        assert_eq!(err.kind, FailureKind::NotAnMcpServer);
        assert_eq!(err.status, Some(302));
        assert!(err.message.contains("redirect"), "{}", err.message);
        Ok(())
    }

    #[tokio::test]
    async fn send_preserves_non_ascii_utf8_header_values_and_refuses_crlf(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let received = Arc::new(tokio::sync::Mutex::new(Vec::<u8>::new()));
        let received_bg = Arc::clone(&received);
        let server = tokio::spawn(async move {
            use tokio::io::AsyncReadExt as _;
            if let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = vec![0u8; 4096];
                if let Ok(n) = stream.read(&mut buf).await {
                    buf.truncate(n);
                    *received_bg.lock().await = buf;
                }
                let _ = stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
                    .await;
            }
        });
        let allow_ip =
            AllowlistEntry::parse("127.0.0.1").ok_or("failed to parse loopback allowlist")?;
        let egress = McpEgress {
            block_private: false,
            allowlist: vec![allow_ip],
            ..McpEgress::default()
        };
        let answer = egress
            .send(
                reqwest::Method::POST,
                &format!("http://127.0.0.1:{}/mcp", addr.port()),
                &[("X-Team".to_string(), "Équipe".to_string())],
                Some("{}".to_string()),
                1024,
            )
            .await?;
        assert_eq!(answer.status, 200);
        let _ = server.await;
        let raw = received.lock().await;
        let expected = "Équipe".as_bytes();
        assert!(
            raw.windows(expected.len()).any(|w| w == expected),
            "expected UTF-8 header value bytes in raw request"
        );

        let crlf_err = egress
            .send(
                reqwest::Method::POST,
                &format!("http://127.0.0.1:{}/mcp", addr.port()),
                &[("X-Bad".to_string(), "one\r\ntwo".to_string())],
                Some("{}".to_string()),
                1024,
            )
            .await
            .err()
            .ok_or("expected CRLF header refusal")?;
        assert!(crlf_err.message.contains("X-Bad"), "{}", crlf_err.message);
        Ok(())
    }
}
