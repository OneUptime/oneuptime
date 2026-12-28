//! Where a request to a project's MCP server may go (Node's `GuardedMcpHttpTransport` behind
//! `DataSource/EgressGuard.ts`, adapted from the Runner's own port in `ou-runbook`): each
//! request goes only to addresses the egress check let through, or through the outbound proxy
//! the server's environment names, and never after a redirect; an HTTPS server's certificate
//! is checked as Node checks it; the answer is read no larger than the request allows; and
//! every failure is described in Node's words.

use std::error::Error as StdError;
use std::fmt;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::header::{HeaderName, HeaderValue};
use ou_http_kit::egress::{check_address, BlockedAddress};
use ou_http_kit::{
    causes, certificate_name_mismatch, certificate_problem, connecting_within,
    node_tls_config_with, pinned_client_direct, AllowlistEntry, CertificateCheck,
    CertificateProblem, NameMismatch, ProxyConfig, TrustRoots,
};

use super::error::{FailureKind, McpError};
use crate::llm::{DnsLookup, SystemDnsLookup};

/// The outbound proxy a request to `url` goes through. One that is set and cannot be used fails
/// the request (#16413).
fn resolve_reqwest_proxy(
    proxies: &ProxyConfig,
    url: &reqwest::Url,
) -> Result<Option<reqwest::Proxy>, McpError> {
    let unusable = |problem: &dyn fmt::Display| {
        McpError::new(
            FailureKind::Unreachable,
            format!("Could not reach the server: {problem}"),
        )
    };
    let proxy = proxies
        .proxy_for(url)
        .map_err(|problem| unusable(&problem))?;
    proxy
        .map(reqwest::Proxy::all)
        .transpose()
        .map_err(|error| unusable(&error))
}

/// What the egress check calls the server (`GuardedMcpHttpTransport`'s `targetLabel`).
const TARGET_LABEL: &str = "MCP server";

/// Upper bound on TCP/TLS handshake establishment before failing the request.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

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
    /// Whether a refusal DNS decided names what it resolved to: unless the deployment blocks
    /// private addresses (`shouldIncludeResolutionDetail`).
    fn include_detail(&self) -> bool {
        !self.block_private
    }

    /// Why `ip` is refused (Node's `checkAddress`, shared in `ou_http_kit::egress`), unless
    /// the allowlist lets it through.
    fn verdict(&self, ip: IpAddr) -> Option<BlockedAddress> {
        match self.allowlist.iter().any(|entry| entry.matches_ip(ip)) {
            true => None,
            false => check_address(ip, self.block_private),
        }
    }

    /// Node's `assertHostnameAllowed`: the addresses `host` may be reached at, all of them
    /// allowed.
    pub(crate) async fn addresses(&self, host: &str, port: u16) -> Result<Vec<IpAddr>, McpError> {
        let bare = host.trim_start_matches('[').trim_end_matches(']');
        if bare.is_empty() {
            return Err(McpError::new(
                FailureKind::NotAnMcpServer,
                format!("{TARGET_LABEL} host is required."),
            ));
        }
        if let Ok(ip) = bare.parse::<IpAddr>() {
            return match self.verdict(ip) {
                Some(verdict) => Err(McpError::new(
                    FailureKind::AddressNotAllowed,
                    format!(
                        "{TARGET_LABEL} host {bare} is not allowed: {}.",
                        verdict.reason
                    ),
                )),
                None => Ok(vec![ip]),
            };
        }
        let unreachable = || {
            McpError::new(
                FailureKind::Unreachable,
                format!("{TARGET_LABEL} host {bare} could not be reached."),
            )
        };
        let label = TARGET_LABEL.to_lowercase();
        let addresses = match self.dns.resolve(bare, port).await {
            Err(_) if !self.include_detail() => return Err(unreachable()),
            Err(_) => {
                return Err(McpError::new(
                    FailureKind::Unreachable,
                    format!("Could not resolve {label} host {bare}: getaddrinfo ENOTFOUND {bare}"),
                ))
            }
            Ok(addresses) if addresses.is_empty() && !self.include_detail() => {
                return Err(unreachable())
            }
            Ok(addresses) if addresses.is_empty() => {
                return Err(McpError::new(
                    FailureKind::Unreachable,
                    format!("Could not resolve {label} host {bare}."),
                ))
            }
            Ok(addresses) => addresses,
        };
        let refused = addresses
            .iter()
            .find_map(|ip| self.verdict(*ip).map(|verdict| (ip, verdict)));
        match refused {
            Some(_) if !self.include_detail() => Err(unreachable()),
            Some((ip, verdict)) => Err(McpError::new(
                FailureKind::AddressNotAllowed,
                format!(
                    "{TARGET_LABEL} host {bare} resolves to {ip}, which is not allowed: {}.",
                    verdict.reason
                ),
            )),
            None => Ok(addresses),
        }
    }

    /// Node's `GuardedMcpHttpTransport.send`: `method` to `url` with `headers` and `body`, to
    /// the addresses the check let through only, or through the outbound proxy the
    /// environment names for `url` (which looks the name up itself, as Node's pinned agents
    /// let it); a redirect is refused. The answer is read up to `max_bytes`.
    pub(crate) async fn send(
        &self,
        method: reqwest::Method,
        url: &str,
        headers: &[(String, String)],
        body: Option<String>,
        max_bytes: usize,
    ) -> Result<Answer, McpError> {
        let invalid = |message: String| McpError::new(FailureKind::NotAnMcpServer, message);
        if url.is_empty() {
            return Err(invalid(format!("{TARGET_LABEL} URL is required.")));
        }
        let url = url::Url::parse(url).map_err(|_| {
            invalid(format!(
                "Invalid {} URL: {url}",
                TARGET_LABEL.to_lowercase()
            ))
        })?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(invalid(format!(
                "{TARGET_LABEL} URL must use http or https (got {}).",
                url.scheme()
            )));
        }
        let host = url.host_str().unwrap_or_default().to_string();
        let port = url.port_or_known_default().unwrap_or_default();
        let addresses = self.addresses(&host, port).await?;
        let is_name = host.parse::<IpAddr>().is_err() && !host.starts_with('[');
        // A certificate is checked against the server's roots, a refusal kept in Node's
        // words. A TLS config that cannot be made fails the request: reqwest's own roots
        // would leave out the certificates `NODE_EXTRA_CA_CERTS` names (#14233).
        let check = CertificateCheck::of_process();
        let tls = node_tls_config_with(check, &self.trust_roots).map_err(|err| {
            McpError::new(
                FailureKind::Unreachable,
                format!(
                    "OneUptime could not set up the TLS client it reaches the {} with: {err}",
                    TARGET_LABEL.to_lowercase()
                ),
            )
        })?;
        // Node's `http` asks for no compressed answer, and reads none.
        let builder = tls.onto(reqwest::Client::builder());
        let mut builder = connecting_within(builder, CONNECT_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .no_gzip()
            .no_brotli()
            .no_deflate();
        // Fail closed when a configured outbound proxy URL cannot be parsed — never fall back
        // to dialing the target directly without the proxy (#16413).
        builder = match resolve_reqwest_proxy(&self.proxies, &url)? {
            Some(proxy) => builder.proxy(proxy),
            None if is_name => pinned_client_direct(builder, &host, addresses),
            None => builder.no_proxy(),
        };
        let failed = |error: reqwest::Error| connection_failure(&error);
        let client = builder.build().map_err(failed)?;
        let mut request = client.request(method, url);
        for (name, value) in headers {
            let header_name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| {
                McpError::new(
                    FailureKind::Other,
                    format!("Header \"{name}\" has an invalid header name."),
                )
            })?;
            // HeaderValue::from_bytes allows non-ASCII UTF-8 bytes (RFC 7230 obs-text, e.g.
            // `X-Team: Équipe`) just as Node's HTTP client sent them, while still rejecting
            // CR/LF and control characters.
            let header_value = HeaderValue::from_bytes(value.as_bytes()).map_err(|_| {
                McpError::new(
                    FailureKind::Other,
                    format!("Header \"{name}\" contains invalid characters."),
                )
            })?;
            request = request.header(header_name, header_value);
        }
        if let Some(body) = body {
            request = request.body(body);
        }
        let response = request.send().await.map_err(failed)?;
        let status = response.status().as_u16();
        if (300..400).contains(&status) {
            return Err(McpError::new(
                FailureKind::NotAnMcpServer,
                format!("The server answered with a redirect (HTTP {status}). Use the address it redirects to as the URL."),
            )
            .with_status(status));
        }
        Ok(Answer {
            status,
            response,
            received: 0,
            max_bytes,
        })
    }
}

/// Node's `describeConnectionError` of a request that got no answer.
pub(crate) fn connection_failure(error: &(dyn StdError + 'static)) -> McpError {
    let unreachable = |message: &str| McpError::new(FailureKind::Unreachable, message);
    // Node names the codes it knows a certificate refusal by; one it does not
    // (UNABLE_TO_GET_ISSUER_CERT_LOCALLY) is said in OpenSSL's words.
    let refusal = certificate_problem(error)
        .map(|problem| match problem {
            CertificateProblem::IssuerUnknown => Err(problem.to_string()),
            CertificateProblem::Other { code, words } if !code.starts_with("CERT_") => {
                Err(words.to_string())
            }
            problem => Ok(problem.code()),
        })
        .or_else(|| certificate_name_mismatch(error).map(|_| Ok(NameMismatch::CODE)));
    if let Some(refusal) = refusal {
        return unreachable(&match refusal {
            Ok(code) => format!("The server's TLS certificate was not accepted ({code})."),
            Err(words) => format!("Could not reach the server: {words}"),
        });
    }
    for cause in causes(error) {
        let io_kind = cause
            .downcast_ref::<std::io::Error>()
            .map(std::io::Error::kind);
        if io_kind == Some(std::io::ErrorKind::ConnectionRefused) {
            return unreachable("The server refused the connection.");
        }
        // Node's ECONNRESET and EPIPE: the connection closed before the answer's head or
        // all of its body came.
        let hung_up = cause
            .downcast_ref::<hyper::Error>()
            .is_some_and(hyper::Error::is_incomplete_message)
            || matches!(
                io_kind,
                Some(
                    std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::BrokenPipe
                        | std::io::ErrorKind::UnexpectedEof
                )
            );
        if hung_up {
            return unreachable("The server closed the connection.");
        }
    }
    let mut words = error.to_string();
    let mut cause = error.source();
    while let Some(current) = cause {
        words = format!("{words}: {current}");
        cause = current.source();
    }
    unreachable(&format!("Could not reach the server: {words}"))
}

/// `Math.round(bytes / 1024)`: a cap in kilobytes, as Node words it.
pub(crate) fn kilobytes(bytes: usize) -> u64 {
    (bytes as f64 / 1024.0).round() as u64
}

/// A server's answer, its body read as it arrives (`McpHttpResponse`).
pub(crate) struct Answer {
    pub(crate) status: u16,
    response: reqwest::Response,
    received: usize,
    max_bytes: usize,
}

impl Answer {
    /// A header's value; several are joined with ", ".
    pub(crate) fn header(&self, name: &str) -> String {
        let values: Vec<&str> = self
            .response
            .headers()
            .get_all(name)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .collect();
        values.join(", ")
    }

    /// The next piece of the body, or `None` once it ends; more than the answer may hold is
    /// refused as too large.
    pub(crate) async fn chunk(&mut self) -> Result<Option<Bytes>, McpError> {
        let Some(chunk) = self
            .response
            .chunk()
            .await
            .map_err(|error| connection_failure(&error))?
        else {
            return Ok(None);
        };
        self.received += chunk.len();
        if self.received > self.max_bytes {
            return Err(McpError::new(
                FailureKind::TooLarge,
                format!(
                    "The server sent more than {} KB in one answer, more than OneUptime reads.",
                    kilobytes(self.max_bytes)
                ),
            ));
        }
        Ok(Some(chunk))
    }

    /// The whole body as text.
    pub(crate) async fn text(&mut self) -> Result<String, McpError> {
        let mut body = Vec::new();
        while let Some(chunk) = self.chunk().await? {
            body.extend_from_slice(&chunk);
        }
        Ok(String::from_utf8_lossy(&body).into_owned())
    }
}

#[cfg(test)]
#[path = "egress_coverage_tests.rs"]
mod coverage_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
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
