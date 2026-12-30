//! Guarded HTTP transport for external MCP servers (Node's `GuardedMcpHttpTransport` behind
//! `DataSource/EgressGuard.ts`), shared between the server (`ou-ai`) and the Runner
//! (`ou-runbook`).

use std::error::Error as StdError;
use std::fmt;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use http::header::{HeaderName, HeaderValue};
use ou_http_kit::egress::{check_address, ip_literal, BlockedAddress};
use ou_http_kit::{
    causes, certificate_name_mismatch, certificate_problem, connecting_within,
    node_tls_config_with, pinned_client_direct, AllowlistEntry, CertificateCheck,
    CertificateProblem, NameMismatch, ProxyConfig, TrustRoots,
};

use super::error::{kilobytes, FailureKind, McpError};

/// Default label used in egress error messages on the server (`GuardedMcpHttpTransport`).
pub const SERVER_TARGET_LABEL: &str = "MCP server";

/// Label used in egress error messages on the Runner (`McpProxyExecutor`).
pub const RUNNER_TARGET_LABEL: &str = "Private MCP server";

/// Upper bound on TCP/TLS handshake establishment before failing the request.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Hostname resolver used by [`McpEgress`]; defaults to [`SystemMcpDnsLookup`] and can be
/// substituted in tests or callers that already hold a custom resolver.
#[async_trait]
pub trait McpDnsLookup: Send + Sync + fmt::Debug {
    /// Resolves `host:port` to its IP addresses.
    async fn resolve(&self, host: &str, port: u16) -> Result<Vec<IpAddr>, String>;
}

/// System DNS resolver backed by `tokio::net::lookup_host`.
#[derive(Debug, Default)]
pub struct SystemMcpDnsLookup;

#[async_trait]
impl McpDnsLookup for SystemMcpDnsLookup {
    async fn resolve(&self, host: &str, port: u16) -> Result<Vec<IpAddr>, String> {
        tokio::net::lookup_host((host, port))
            .await
            .map(|addrs| addrs.map(|addr| addr.ip()).collect())
            .map_err(|_| format!("getaddrinfo ENOTFOUND {host}"))
    }
}

/// The outbound proxy a request to `url` goes through. One that is set and cannot be used fails
/// the request (#16413).
pub fn resolve_reqwest_proxy(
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

/// Egress, TLS, proxy, and DNS policy for HTTP requests to an external MCP server.
#[derive(Clone)]
pub struct McpEgress {
    /// Label used in error wording (`"MCP server"` on server, `"Private MCP server"` on Runner).
    pub target_label: &'static str,
    /// Whether private network addresses are refused (`DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES` or
    /// OneUptime Cloud's `BILLING_ENABLED`). Loopback, link-local, and cloud metadata addresses
    /// are always refused unless explicitly allowlisted.
    pub block_private: bool,
    /// Whether DNS refusal messages include resolved IP / resolver details
    /// (`shouldIncludeResolutionDetail`).
    pub include_detail: bool,
    /// Addresses explicitly let through regardless of `block_private`.
    pub allowlist: Vec<AllowlistEntry>,
    /// Outbound HTTP/HTTPS proxy settings.
    pub proxies: ProxyConfig,
    /// Trust roots an HTTPS server's certificate must chain to.
    pub trust_roots: TrustRoots,
    /// DNS resolver used for hostnames.
    pub dns: Arc<dyn McpDnsLookup>,
}

impl fmt::Debug for McpEgress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpEgress")
            .field("target_label", &self.target_label)
            .field("block_private", &self.block_private)
            .field("include_detail", &self.include_detail)
            .field("allowlist", &self.allowlist)
            .field("proxies", &self.proxies)
            .finish_non_exhaustive()
    }
}

impl Default for McpEgress {
    fn default() -> Self {
        Self {
            target_label: SERVER_TARGET_LABEL,
            block_private: false,
            include_detail: true,
            allowlist: Vec::new(),
            proxies: ProxyConfig::default(),
            trust_roots: TrustRoots::of_process(),
            dns: Arc::new(SystemMcpDnsLookup),
        }
    }
}

impl McpEgress {
    /// Why `ip` is refused (Node's `checkAddress`, shared in `ou_http_kit::egress`), unless the
    /// allowlist lets it through.
    fn verdict(&self, ip: IpAddr) -> Option<BlockedAddress> {
        match self.allowlist.iter().any(|entry| entry.matches_ip(ip)) {
            true => None,
            false => check_address(ip, self.block_private),
        }
    }

    /// Node's `assertHostnameAllowed`: the addresses `host` may be reached at, all of them
    /// allowed.
    pub async fn addresses(&self, host: &str, port: u16) -> Result<Vec<IpAddr>, McpError> {
        let label = self.target_label;
        let bare = host.trim_start_matches('[').trim_end_matches(']');
        if bare.is_empty() {
            return Err(McpError::new(
                FailureKind::NotAnMcpServer,
                format!("{label} host is required."),
            ));
        }
        if let Some(ip) = ip_literal(bare) {
            return match self.verdict(ip) {
                Some(verdict) => Err(McpError::new(
                    FailureKind::AddressNotAllowed,
                    format!("{label} host {bare} is not allowed: {}.", verdict.reason),
                )),
                None => Ok(vec![ip]),
            };
        }
        let unreachable = || {
            McpError::new(
                FailureKind::Unreachable,
                format!("{label} host {bare} could not be reached."),
            )
        };
        let lower_label = label.to_lowercase();
        let addresses = match self.dns.resolve(bare, port).await {
            Err(_) if !self.include_detail => return Err(unreachable()),
            Err(_) => {
                return Err(McpError::new(
                    FailureKind::Unreachable,
                    format!(
                        "Could not resolve {lower_label} host {bare}: getaddrinfo ENOTFOUND {bare}"
                    ),
                ))
            }
            Ok(addresses) if addresses.is_empty() && !self.include_detail => {
                return Err(unreachable())
            }
            Ok(addresses) if addresses.is_empty() => {
                return Err(McpError::new(
                    FailureKind::Unreachable,
                    format!("Could not resolve {lower_label} host {bare}."),
                ))
            }
            Ok(addresses) => addresses,
        };
        let refused = addresses
            .iter()
            .find_map(|ip| self.verdict(*ip).map(|verdict| (ip, verdict)));
        match refused {
            Some(_) if !self.include_detail => Err(unreachable()),
            Some((ip, verdict)) => Err(McpError::new(
                FailureKind::AddressNotAllowed,
                format!(
                    "{label} host {bare} resolves to {ip}, which is not allowed: {}.",
                    verdict.reason
                ),
            )),
            None => Ok(addresses),
        }
    }

    /// Node's `GuardedMcpHttpTransport.send`: sends `method` to `url` with `headers` and `body`,
    /// pinned to allowed addresses (or through the configured outbound proxy), refusing redirects
    /// and enforcing `max_bytes`.
    pub async fn send(
        &self,
        method: reqwest::Method,
        url: &str,
        headers: &[(String, String)],
        body: Option<String>,
        max_bytes: usize,
    ) -> Result<Answer, McpError> {
        let label = self.target_label;
        let invalid = |message: String| McpError::new(FailureKind::NotAnMcpServer, message);
        if url.is_empty() {
            return Err(invalid(format!("{label} URL is required.")));
        }
        let parsed = url::Url::parse(url)
            .map_err(|_| invalid(format!("Invalid {} URL: {url}", label.to_lowercase())))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(invalid(format!(
                "{label} URL must use http or https (got {}).",
                parsed.scheme()
            )));
        }
        let host = parsed.host_str().unwrap_or_default().to_string();
        let port = parsed.port_or_known_default().unwrap_or_default();
        let addresses = self.addresses(&host, port).await?;
        let is_name = host.parse::<IpAddr>().is_err() && !host.starts_with('[');
        // Fail closed when the TLS configuration cannot be built so NODE_EXTRA_CA_CERTS roots
        // are never silently dropped (#14233).
        let check = CertificateCheck::of_process();
        let tls = node_tls_config_with(check, &self.trust_roots).map_err(|err| {
            McpError::new(
                FailureKind::Unreachable,
                format!(
                    "OneUptime could not set up the TLS client it reaches the {} with: {err}",
                    label.to_lowercase()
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
        // Fail closed when a configured outbound proxy URL cannot be parsed (#16413).
        builder = match resolve_reqwest_proxy(&self.proxies, &parsed)? {
            Some(proxy) => builder.proxy(proxy),
            None if is_name => pinned_client_direct(builder, &host, addresses),
            None => builder.no_proxy(),
        };
        let failed = |error: reqwest::Error| connection_failure(&error);
        let client = builder.build().map_err(failed)?;
        let mut request = client.request(method, parsed);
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
pub fn connection_failure(error: &(dyn StdError + 'static)) -> McpError {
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
        // Node's ECONNRESET and EPIPE: the connection closed before the answer's head or all of
        // its body came.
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

/// A server's answer, its body read as it arrives (`McpHttpResponse`).
pub struct Answer {
    /// HTTP status code.
    pub status: u16,
    response: reqwest::Response,
    received: usize,
    max_bytes: usize,
}

impl fmt::Debug for Answer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Answer")
            .field("status", &self.status)
            .field("received", &self.received)
            .field("max_bytes", &self.max_bytes)
            .finish_non_exhaustive()
    }
}

impl Answer {
    /// A header's value; several are joined with `", "`.
    pub fn header(&self, name: &str) -> String {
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
    pub async fn chunk(&mut self) -> Result<Option<Bytes>, McpError> {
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
    pub async fn text(&mut self) -> Result<String, McpError> {
        let mut body = Vec::new();
        while let Some(chunk) = self.chunk().await? {
            body.extend_from_slice(&chunk);
        }
        Ok(String::from_utf8_lossy(&body).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_http_kit::node_tls_config_trusting;
    use ou_tls::testing::{Certificate, Server, Speaks, TestError, UsedBy, Wanted, HOST};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    /// What Node's describeConnectionError said of each refusal.
    #[tokio::test]
    async fn a_refused_certificate_is_told_as_nodes_transport_told_it() -> Result<(), TestError> {
        let ca = Certificate::self_signed(Wanted::authority("Lab Root"))?;
        let for_clients = Wanted {
            used_by: UsedBy::Clients,
            ..Wanted::default()
        };
        for (wanted, host, said) in [
            (
                Wanted::default(),
                "other.example.com",
                "The server's TLS certificate was not accepted (ERR_TLS_CERT_ALTNAME_INVALID).",
            ),
            (
                for_clients,
                HOST,
                "Could not reach the server: unsuitable certificate purpose",
            ),
        ] {
            let presents = Speaks::Tls13.server(&ca.sign(wanted)?, None)?;
            let server = Server::answering(presents, "").await?;
            let tls = node_tls_config_trusting(CertificateCheck::Required, &ca.pem()?)?;
            let stream = TcpStream::connect(server.address).await?;
            let refused = tls
                .connect(host, stream)
                .await
                .err()
                .ok_or("it was taken")?;
            assert_eq!(connection_failure(&refused).message, said);
        }
        Ok(())
    }

    #[tokio::test]
    async fn shared_mcp_egress_preserves_utf8_headers_and_refuses_crlf() -> Result<(), TestError> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let received = Arc::new(tokio::sync::Mutex::new(Vec::<u8>::new()));
        let received_bg = Arc::clone(&received);
        let server = tokio::spawn(async move {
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
            target_label: RUNNER_TARGET_LABEL,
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
            .await
            .map_err(|e| e.message)?;
        assert_eq!(answer.status, 200);
        let _ = server.await;
        let raw = received.lock().await;
        let expected = "Équipe".as_bytes();
        assert!(raw.windows(expected.len()).any(|w| w == expected));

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
            .ok_or("CRLF header must be refused")?;
        assert_eq!(crlf_err.kind, FailureKind::Other);
        Ok(())
    }
}
