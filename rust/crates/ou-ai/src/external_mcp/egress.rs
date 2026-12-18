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

use bytes::Bytes;
use ou_http_kit::egress::{check_address, BlockedAddress};
use ou_http_kit::{
    certificate_name_mismatch, certificate_problem, node_tls_config_with, AllowlistEntry,
    CertificateCheck, CertificateProblem, NameMismatch, PinnedDnsResolver, ProxyConfig, TrustRoots,
};

use super::error::{FailureKind, McpError};
use crate::llm::{DnsLookup, SystemDnsLookup};

/// What the egress check calls the server (`GuardedMcpHttpTransport`'s `targetLabel`).
const TARGET_LABEL: &str = "MCP server";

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
        let tls =
            node_tls_config_with(CertificateCheck::Required, &self.trust_roots).map_err(|err| {
                McpError::new(
                    FailureKind::Unreachable,
                    format!(
                        "OneUptime could not set up the TLS client it reaches the {} with: {err}",
                        TARGET_LABEL.to_lowercase()
                    ),
                )
            })?;
        // Node's `http` asks for no compressed answer, and reads none.
        let mut builder = reqwest::Client::builder()
            .use_preconfigured_tls(tls)
            .redirect(reqwest::redirect::Policy::none())
            .no_gzip()
            .no_brotli()
            .no_deflate();
        builder = match self
            .proxies
            .proxy_for(&url)
            .and_then(|proxy| reqwest::Proxy::all(proxy).ok())
        {
            Some(proxy) => builder.proxy(proxy),
            None if is_name => builder
                .no_proxy()
                .dns_resolver(Arc::new(PinnedDnsResolver::new(host, addresses))),
            None => builder.no_proxy(),
        };
        let failed = |error: reqwest::Error| connection_failure(&error);
        let client = builder.build().map_err(failed)?;
        let mut request = client.request(method, url);
        for (name, value) in headers {
            request = request.header(name.as_str(), value.as_str());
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
            problem => Ok(problem.code()),
        })
        .or_else(|| certificate_name_mismatch(error).map(|_| Ok(NameMismatch::CODE)));
    if let Some(refusal) = refusal {
        return unreachable(&match refusal {
            Ok(code) => format!("The server's TLS certificate was not accepted ({code})."),
            Err(words) => format!("Could not reach the server: {words}"),
        });
    }
    let mut cause: Option<&(dyn StdError + 'static)> = Some(error);
    while let Some(current) = cause {
        let io_kind = current
            .downcast_ref::<std::io::Error>()
            .map(std::io::Error::kind);
        if io_kind == Some(std::io::ErrorKind::ConnectionRefused) {
            return unreachable("The server refused the connection.");
        }
        // Node's ECONNRESET and EPIPE: the connection closed before the answer's head or
        // all of its body came.
        let hung_up = current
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
        cause = current.source();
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
