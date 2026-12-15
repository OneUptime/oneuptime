//! A proxied call to a Streamable HTTP or legacy HTTP+SSE (protocol 2024-11-05)
//! MCP server, as Node's `McpClient` makes it
//! (Common/Server/Utils/AI/Mcp/McpClient.ts) through its guarded
//! transport (McpHttpTransport.ts, DataSource/EgressGuard.ts): each request
//! goes only to addresses the egress check let through, or through the
//! outbound proxy the Runner's environment names, and never after a
//! redirect; an HTTPS server's certificate is checked as Node checks it;
//! the server's answer is read as JSON or as an event stream, no larger
//! than the call allows; and every failure is described in Node's words.
//! OAuth client credentials are traded for a token as Node's `McpSignIn`
//! trades them.

use std::collections::HashMap;
use std::error::Error as StdError;
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::task::Poll;
use std::time::{Duration, Instant};

use base64::Engine as _;
use bytes::Bytes;
use ou_http_kit::{
    certificate_name_mismatch, certificate_problem, node_tls_config_with, AllowlistEntry,
    CertificateCheck, CertificateProblem, NameMismatch, PinnedDnsResolver, ProxyConfig, TrustRoots,
};
use parking_lot::Mutex;
use tokio::sync::mpsc;
use tokio::task::AbortHandle;

use crate::js_json::{self, encode_uri_component, js_slice, utf16_len, JsJson};
use crate::kubectl_policy::js_trim;
use crate::mcp_proxy::{
    self, Credentials, FailureKind, HttpTarget, McpError, OAuthClient, Operation, ProxyContext,
    ProxyRequest,
};

/// The MCP revision the Runner asks for (`MCP_CLIENT_PROTOCOL_VERSION`).
pub(crate) const CLIENT_PROTOCOL_VERSION: &str = "2025-11-25";
/// What the Runner says it is when the call names nothing.
const DEFAULT_USER_AGENT: &str = "OneUptime-Runner-MCP-Proxy/1.0";
/// What a request takes for an answer.
const ACCEPT: &str = "application/json, text/event-stream";
/// How long ending a session, or answering a server's own request, may
/// take before it is left to the server.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);
/// How much of an error answer is read to say what the server said.
const MAX_ERROR_EXCERPT_CHARS: usize = 300;
/// How much of an event stream the Runner reads.
const MAX_SSE_STREAM_BYTES: usize = 64 * 1024 * 1024;
/// How much of a token answer the Runner reads.
const MAX_TOKEN_RESPONSE_BYTES: usize = 64 * 1024;
/// How much of a closing or reply answer the Runner reads.
const MAX_SMALL_ANSWER_BYTES: usize = 1024;
/// What a secret is replaced with in a client's message.
const CLIENT_REDACTED: &str = "[redacted]";
/// What the egress check calls the server.
const TARGET_LABEL: &str = "Private MCP server";
/// How long before its expiry a cached token is replaced.
const TOKEN_REFRESH_MARGIN: Duration = Duration::from_secs(60);
/// How long a token that names no lifetime is kept.
const DEFAULT_TOKEN_LIFETIME: Duration = Duration::from_secs(5 * 60);
/// The longest a token is kept.
const MAX_TOKEN_LIFETIME_SECS: f64 = 24.0 * 60.0 * 60.0;
/// How many tokens the Runner keeps before it forgets them all.
const MAX_CACHED_TOKENS: usize = 500;

/// IPv4 ranges no request reaches, and why (`ALWAYS_BLOCKED_IPV4_RANGE_SPECS`).
const ALWAYS_BLOCKED_IPV4: &[([u8; 4], u32, &str)] = &[
    ([127, 0, 0, 0], 8, "loopback address"),
    (
        [169, 254, 0, 0],
        16,
        "link-local address (cloud metadata range)",
    ),
    ([100, 100, 100, 200], 32, "cloud metadata address"),
    ([168, 63, 129, 16], 32, "cloud platform metadata address"),
    ([192, 0, 0, 192], 32, "cloud metadata address"),
    ([0, 0, 0, 0], 8, "unspecified address"),
    ([224, 0, 0, 0], 4, "multicast address"),
    ([240, 0, 0, 0], 4, "reserved address"),
];

/// IPv4 ranges a request reaches only when the call allows private
/// networks (`PRIVATE_IPV4_RANGE_SPECS`).
const PRIVATE_IPV4: &[([u8; 4], u32, &str)] = &[
    ([10, 0, 0, 0], 8, "private network address"),
    ([172, 16, 0, 0], 12, "private network address"),
    ([192, 168, 0, 0], 16, "private network address"),
    ([100, 64, 0, 0], 10, "carrier-grade NAT address"),
    ([192, 0, 0, 0], 24, "IETF protocol assignment address"),
    ([198, 18, 0, 0], 15, "benchmarking address"),
    ([192, 0, 2, 0], 24, "documentation address"),
    ([198, 51, 100, 0], 24, "documentation address"),
    ([203, 0, 113, 0], 24, "documentation address"),
];

/// Why the egress check refuses an address, and whether it is a private
/// network's (`AddressVerdict`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Verdict {
    reason: &'static str,
    private_network: bool,
}

/// Node's `checkIpv4`.
fn ipv4_verdict(ip: Ipv4Addr, block_private: bool) -> Option<Verdict> {
    if ip == Ipv4Addr::BROADCAST {
        return Some(Verdict {
            reason: "broadcast address",
            private_network: false,
        });
    }
    let address = u32::from(ip);
    let within = |(base, bits, _): &&([u8; 4], u32, &str)| {
        let mask = u32::MAX << (32 - bits);
        address & mask == u32::from_be_bytes(*base) & mask
    };
    if let Some((_, _, reason)) = ALWAYS_BLOCKED_IPV4.iter().find(within) {
        return Some(Verdict {
            reason,
            private_network: false,
        });
    }
    PRIVATE_IPV4
        .iter()
        .filter(|_| block_private)
        .find(within)
        .map(|(_, _, reason)| Verdict {
            reason,
            private_network: true,
        })
}

/// The IPv4 address two groups of an IPv6 one hold.
fn embedded_ipv4(high: u16, low: u16) -> Ipv4Addr {
    Ipv4Addr::from((u32::from(high) << 16) | u32::from(low))
}

/// Node's `checkIpv6`.
fn ipv6_verdict(ip: Ipv6Addr, block_private: bool) -> Option<Verdict> {
    let groups = ip.segments();
    let blocked = |reason| {
        Some(Verdict {
            reason,
            private_network: false,
        })
    };
    let private = |reason| {
        Some(Verdict {
            reason,
            private_network: true,
        })
    };
    if groups[..5] == [0; 5] && groups[5] == 0xffff || groups[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
        return ipv4_verdict(embedded_ipv4(groups[6], groups[7]), block_private);
    }
    if ip == Ipv6Addr::UNSPECIFIED {
        return blocked("unspecified address");
    }
    if ip == Ipv6Addr::LOCALHOST {
        return blocked("loopback address");
    }
    if groups[..2] == [0xfd00, 0x0ec2] || groups == [0xfd20, 0xce, 0, 0, 0, 0, 0, 0x254] {
        return blocked("cloud metadata address");
    }
    if groups[..3] == [0x64, 0xff9b, 1] || groups[..6] == [0, 0, 0, 0, 0xffff, 0] {
        return blocked("IPv4 translation address");
    }
    if groups[..6] == [0; 6] {
        return ipv4_verdict(embedded_ipv4(groups[6], groups[7]), block_private);
    }
    if groups[0] == 0x2002 {
        return ipv4_verdict(embedded_ipv4(groups[1], groups[2]), block_private);
    }
    if groups[..2] == [0x2001, 0] {
        // Teredo: the server's address, and the client's, inverted.
        let server = ipv4_verdict(embedded_ipv4(groups[2], groups[3]), block_private);
        let client = ipv4_verdict(embedded_ipv4(!groups[6], !groups[7]), block_private);
        let strictest = [server, client]
            .into_iter()
            .flatten()
            .min_by_key(|verdict| verdict.private_network);
        return strictest;
    }
    if groups[0] & 0xffc0 == 0xfe80 {
        return blocked("link-local address");
    }
    if groups[0] & 0xff00 == 0xff00 {
        return blocked("multicast address");
    }
    if !block_private {
        return None;
    }
    if groups[0] & 0xfe00 == 0xfc00 || groups[0] & 0xffc0 == 0xfec0 {
        return private("private network address");
    }
    if groups[..2] == [0x2001, 0x0db8] {
        return private("documentation address");
    }
    None
}

/// Node's `checkAddress` of an address.
fn address_verdict(ip: IpAddr, block_private: bool) -> Option<Verdict> {
    match ip {
        IpAddr::V4(ip) => ipv4_verdict(ip, block_private),
        IpAddr::V6(ip) => ipv6_verdict(ip, block_private),
    }
}

/// Node's `parseBooleanEnvVar` of a switch that is off by default: on
/// only when it says true (trimmed and in any case, or exactly so).
fn switch_on(context: &ProxyContext<'_>, name: &str, exact: bool) -> bool {
    context.base_env.get(name).is_some_and(|value| match exact {
        true => value == "true",
        false => js_trim(value).eq_ignore_ascii_case("true"),
    })
}

/// The egress check of a call's requests (`DataSourceEgressGuard`, with
/// the call's `allowPrivateNetwork`).
struct Egress<'a> {
    block_private: bool,
    /// Whether a refusal DNS decided names what it resolved to: unless the
    /// deployment blocks private addresses (`shouldIncludeResolutionDetail`).
    include_detail: bool,
    allowlist: &'a [AllowlistEntry],
    /// The outbound proxy the Runner's environment names.
    proxies: ProxyConfig,
    /// The certificates an HTTPS server's must chain to: the Runner's.
    trust_roots: &'a TrustRoots,
}

impl<'a> Egress<'a> {
    fn new(target: &HttpTarget, context: &ProxyContext<'a>) -> Self {
        let deployment_blocks_private =
            switch_on(context, "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", false)
                || switch_on(context, "BILLING_ENABLED", true);
        Self {
            block_private: !target.allow_private_network,
            include_detail: !deployment_blocks_private,
            allowlist: context.egress_allowlist,
            proxies: ProxyConfig::from_map(context.base_env),
            trust_roots: context.trust_roots,
        }
    }

    /// The verdict on `ip`, unless the allowlist lets it through.
    fn verdict(&self, ip: IpAddr) -> Option<Verdict> {
        match self.allowlist.iter().any(|entry| entry.matches_ip(ip)) {
            true => None,
            false => address_verdict(ip, self.block_private),
        }
    }

    /// Node's `assertHostnameAllowed`: the addresses `host` may be reached
    /// at, all of them allowed.
    async fn addresses(&self, host: &str, port: u16) -> Result<Vec<IpAddr>, McpError> {
        let bare = host.trim_start_matches('[').trim_end_matches(']');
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
        let resolved: Result<Vec<IpAddr>, String> = tokio::net::lookup_host((bare, port))
            .await
            .map(|found| found.map(|address| address.ip()).collect())
            .map_err(|_| format!("getaddrinfo ENOTFOUND {bare}"));
        let unreachable = || {
            McpError::new(
                FailureKind::Unreachable,
                format!("{TARGET_LABEL} host {bare} could not be reached."),
            )
        };
        let addresses = match resolved {
            Err(_) if !self.include_detail => return Err(unreachable()),
            Err(detail) => {
                return Err(McpError::new(
                    FailureKind::Unreachable,
                    format!("Could not resolve private mcp server host {bare}: {detail}"),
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
                    "{TARGET_LABEL} host {bare} resolves to {ip}, which is not allowed: {}.",
                    verdict.reason
                ),
            )),
            None => Ok(addresses),
        }
    }

    /// Node's `GuardedMcpHttpTransport.send`: `method` to `url` with
    /// `headers` and `body`, to the addresses the check let through only,
    /// or through the outbound proxy the Runner's environment names for
    /// `url` (which looks the name up itself, as Node's pinned agents let
    /// it); a redirect is refused. The answer is read up to `max_bytes`.
    async fn send(
        &self,
        method: reqwest::Method,
        url: &url::Url,
        headers: &[(String, String)],
        body: Option<String>,
        max_bytes: usize,
    ) -> Result<Answer, McpError> {
        // A URL validated before the call reaches this: it has a host.
        let host = url.host_str().unwrap_or_default().to_string();
        let port = url.port_or_known_default().unwrap_or_default();
        let addresses = self.addresses(&host, port).await?;
        let is_name = host.parse::<IpAddr>().is_err() && !host.starts_with('[');
        // A certificate is checked against the Runner's roots, a refusal
        // kept in Node's words; the TLS config is reqwest's own if that
        // config could not be made.
        let mut builder = node_tls_config_with(CertificateCheck::Required, self.trust_roots)
            .into_iter()
            .fold(
                reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()),
                |builder, tls| builder.use_preconfigured_tls(tls),
            );
        builder = match self
            .proxies
            .proxy_for(url)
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
        let mut request = client.request(method, url.clone());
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
fn connection_failure(error: &(dyn StdError + 'static)) -> McpError {
    let unreachable = |message: &str| McpError::new(FailureKind::Unreachable, message);
    // Node names the codes it knows a certificate refusal by; one it does
    // not (UNABLE_TO_GET_ISSUER_CERT_LOCALLY) is said in OpenSSL's words.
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
        // Node's ECONNRESET and EPIPE: the connection closed before the
        // answer's head or all of its body came.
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

/// A server's answer, its body read as it arrives (`McpHttpResponse`).
struct Answer {
    status: u16,
    response: reqwest::Response,
    received: usize,
    max_bytes: usize,
}

impl Answer {
    /// A header's value; several are joined with ", ".
    fn header(&self, name: &str) -> String {
        let values: Vec<&str> = self
            .response
            .headers()
            .get_all(name)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .collect();
        values.join(", ")
    }

    /// The next piece of the body, or `None` once it ends; more than the
    /// answer may hold is refused as too large.
    async fn chunk(&mut self) -> Result<Option<Bytes>, McpError> {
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
                    mcp_proxy::kilobytes(self.max_bytes)
                ),
            ));
        }
        Ok(Some(chunk))
    }

    /// The whole body as text.
    async fn text(&mut self) -> Result<String, McpError> {
        let mut body = Vec::new();
        while let Some(chunk) = self.chunk().await? {
            body.extend_from_slice(&chunk);
        }
        Ok(String::from_utf8_lossy(&body).into_owned())
    }
}

/// Node's `McpSseParser`: the events of a `text/event-stream`, read line
/// by line as the stream arrives. Enforces `max_event_chars` per line/event
/// (`McpSseEventTooLargeError`) so an unbounded event on a long-lived SSE
/// stream is refused instead of buffered.
struct SseParser {
    pending: Vec<u8>,
    pending_chars: usize,
    skip_line_feed: bool,
    data: Vec<String>,
    data_chars: usize,
    event: String,
    max_event_chars: usize,
}

impl SseParser {
    fn new(max_event_chars: usize) -> Self {
        Self {
            pending: Vec::new(),
            pending_chars: 0,
            skip_line_feed: false,
            data: Vec::new(),
            data_chars: 0,
            event: String::new(),
            max_event_chars,
        }
    }

    fn event_too_large(&self) -> McpError {
        McpError::new(
            FailureKind::TooLarge,
            format!(
                "The server sent an event larger than {} characters, more than OneUptime reads.",
                self.max_event_chars
            ),
        )
    }

    /// The `(type, data)` of each event `chunk` completes.
    fn push(&mut self, chunk: &[u8]) -> Result<Vec<(String, String)>, McpError> {
        let mut events = Vec::new();
        let mut rest = chunk;
        if std::mem::take(&mut self.skip_line_feed) && rest.first() == Some(&b'\n') {
            rest = &rest[1..];
        }
        while let Some(end) = rest
            .iter()
            .position(|byte| *byte == b'\n' || *byte == b'\r')
        {
            self.pending.extend_from_slice(&rest[..end]);
            let line = String::from_utf8_lossy(&std::mem::take(&mut self.pending)).into_owned();
            self.pending_chars = 0;
            let carriage_return = rest[end] == b'\r';
            rest = &rest[end + 1..];
            if carriage_return {
                match rest.first() {
                    Some(b'\n') => rest = &rest[1..],
                    Some(_) => {}
                    // The \n of a \r\n may come with the next chunk.
                    None => self.skip_line_feed = true,
                }
            }
            if let Some(event) = self.line(&line)? {
                events.push(event);
            }
        }
        if !rest.is_empty() {
            let text = String::from_utf8_lossy(rest);
            self.pending_chars += utf16_len(&text);
            if self.pending_chars > self.max_event_chars {
                return Err(self.event_too_large());
            }
            self.pending.extend_from_slice(rest);
        }
        Ok(events)
    }

    /// One line: the event it completes, if it is a blank one.
    fn line(&mut self, line: &str) -> Result<Option<(String, String)>, McpError> {
        if line.is_empty() {
            let data = std::mem::take(&mut self.data);
            self.data_chars = 0;
            let event = std::mem::take(&mut self.event);
            return Ok((!data.is_empty()).then(|| {
                let name = if event.is_empty() {
                    "message".to_string()
                } else {
                    event
                };
                (name, data.join("\n"))
            }));
        }
        if line.starts_with(':') {
            return Ok(None);
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "data" => {
                self.data_chars += utf16_len(value) + 1;
                if self.data_chars > self.max_event_chars {
                    return Err(self.event_too_large());
                }
                self.data.push(value.to_string());
            }
            "event" => self.event = value.to_string(),
            // A comment (an empty field), "id", "retry" and unknown fields
            // say nothing the Runner reads.
            _ => {}
        }
        Ok(None)
    }
}

/// Which HTTP MCP transport a connected session is using.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionTransport {
    StreamableHttp,
    Sse,
}

impl SessionTransport {
    fn as_str(self) -> &'static str {
        match self {
            Self::StreamableHttp => "StreamableHttp",
            Self::Sse => "Sse",
        }
    }
}

/// Events produced by the background reader draining an HTTP+SSE GET stream.
enum SseEvent {
    Endpoint(String),
    Messages(Vec<JsJson>),
    Closed(McpError),
}

/// RAII handle to the background HTTP+SSE stream reader task.
/// Dropping it aborts the reader task and closes the open GET stream.
struct SseReader {
    rx: mpsc::UnboundedReceiver<SseEvent>,
    abort_handle: AbortHandle,
}

impl SseReader {
    fn spawn(mut answer: Answer, max_event_chars: usize) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let handle = tokio::spawn(async move {
            let mut parser = SseParser::new(max_event_chars);
            loop {
                match answer.chunk().await {
                    Ok(Some(chunk)) => {
                        let events = match parser.push(&chunk) {
                            Ok(events) => events,
                            Err(err) => {
                                let _ = tx.send(SseEvent::Closed(err));
                                break;
                            }
                        };
                        let mut failed = false;
                        for (event, data) in events {
                            if event == "endpoint" {
                                if tx.send(SseEvent::Endpoint(data)).is_err() {
                                    failed = true;
                                    break;
                                }
                            } else if event == "message" {
                                match read_messages(&data) {
                                    Ok(messages) => {
                                        if tx.send(SseEvent::Messages(messages)).is_err() {
                                            failed = true;
                                            break;
                                        }
                                    }
                                    Err(err) => {
                                        let _ = tx.send(SseEvent::Closed(err));
                                        failed = true;
                                        break;
                                    }
                                }
                            }
                        }
                        if failed {
                            break;
                        }
                    }
                    Ok(None) => {
                        let _ = tx.send(SseEvent::Closed(McpError::new(
                            FailureKind::Unreachable,
                            "The server closed its event stream.",
                        )));
                        break;
                    }
                    Err(err) => {
                        let _ = tx.send(SseEvent::Closed(err));
                        break;
                    }
                }
            }
        });
        Self {
            rx,
            abort_handle: handle.abort_handle(),
        }
    }
}

impl Drop for SseReader {
    fn drop(&mut self) {
        self.abort_handle.abort();
    }
}

/// An active legacy HTTP+SSE MCP session (protocol 2024-11-05): the validated
/// same-origin POST endpoint and the open GET event stream reader.
struct SseSession {
    endpoint: url::Url,
    reader: SseReader,
}

/// What the server said it is (`McpServerHandshake`).
#[derive(Debug, Clone)]
struct Handshake {
    transport: SessionTransport,
    protocol_version: String,
    offers_tools: bool,
    server_name: Option<String>,
    server_title: Option<String>,
    server_version: Option<String>,
    instructions: Option<String>,
}

impl Handshake {
    /// Node's `handshakeToJson`.
    fn to_json(&self) -> JsJson {
        let mut server_info = Vec::new();
        for (key, value) in [
            ("name", &self.server_name),
            ("title", &self.server_title),
            ("version", &self.server_version),
        ] {
            if let Some(value) = value {
                server_info.push((key.to_string(), JsJson::String(value.clone())));
            }
        }
        let capabilities = match self.offers_tools {
            true => vec![("tools".to_string(), JsJson::Object(Vec::new()))],
            false => Vec::new(),
        };
        let mut handshake = vec![
            (
                "protocolVersion".to_string(),
                JsJson::String(self.protocol_version.clone()),
            ),
            ("serverInfo".to_string(), JsJson::Object(server_info)),
            ("capabilities".to_string(), JsJson::Object(capabilities)),
        ];
        if let Some(instructions) = &self.instructions {
            handshake.push((
                "instructions".to_string(),
                JsJson::String(instructions.clone()),
            ));
        }
        JsJson::Object(handshake)
    }
}

/// A field of a JSON object.
fn field<'v>(value: &'v JsJson, name: &str) -> Option<&'v JsJson> {
    match value {
        JsJson::Object(entries) => entries
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, item)| item),
        _ => None,
    }
}

/// `readText`: a field's trimmed text, when it is text that is not blank.
fn read_text(value: Option<&JsJson>) -> Option<String> {
    match value {
        Some(JsJson::String(text)) if !js_trim(text).is_empty() => Some(js_trim(text).to_string()),
        _ => None,
    }
}

/// `idKey`: the key a JSON-RPC id is filed under (a number and its text
/// are the same id).
fn id_key(id: Option<&JsJson>) -> String {
    match id {
        Some(id @ (JsJson::Number(_) | JsJson::String(_))) => js_json::js_string(id),
        _ => String::new(),
    }
}

/// Node's `readMessages`: the JSON-RPC messages `text` holds.
fn read_messages(text: &str) -> Result<Vec<JsJson>, McpError> {
    let parsed = js_json::parse(text, mcp_proxy::MAX_ANSWER_DEPTH).ok_or_else(|| {
        McpError::new(
            FailureKind::NotAnMcpServer,
            "The server sent a message that is not JSON.",
        )
    })?;
    let messages = match parsed {
        JsJson::Array(items) => items,
        other => vec![other],
    };
    Ok(messages
        .into_iter()
        .filter(|message| matches!(message, JsJson::Object(_)))
        .collect())
}

/// A message is a request or notification of the server's own.
fn is_server_request(message: &JsJson) -> bool {
    matches!(field(message, "method"), Some(JsJson::String(_)))
}

/// Why a request failed.
enum Failure {
    /// The server ended the session: a new one is started and the request
    /// sent again.
    SessionEnded,
    Mcp(McpError),
}

impl From<McpError> for Failure {
    fn from(error: McpError) -> Self {
        Self::Mcp(error)
    }
}

/// Node's `McpClient`, supporting Streamable HTTP and legacy HTTP+SSE
/// (protocol 2024-11-05), for one call.
struct Client<'a> {
    url: &'a url::Url,
    egress: Egress<'a>,
    headers: Vec<(String, String)>,
    sign_in: Option<SignIn<'a>>,
    user_agent: String,
    secrets: &'a mut Vec<String>,
    max_bytes: usize,
    timeout: Duration,
    next_id: u64,
    session_id: Option<String>,
    handshake: Option<Handshake>,
    sse_session: Option<SseSession>,
    /// Whether the sign-in is asking its token URL for a token, which the
    /// session's and the call's deadlines let run to its own end.
    signing_in: Arc<AtomicBool>,
}

/// Runs `request` against the HTTP MCP server `target` (Streamable HTTP with
/// fallback to legacy HTTP+SSE), signing in with `credentials`, within
/// `timeout_ms`; the operation's result, or why there is none. The values
/// the sign-in adds (an access token) are added to `secrets`.
pub(crate) async fn run(
    request: &ProxyRequest,
    target: &HttpTarget,
    credentials: &Credentials,
    secrets: &mut Vec<String>,
    timeout_ms: u64,
    context: &ProxyContext<'_>,
) -> Result<(JsJson, &'static str), McpError> {
    let mut client = Client {
        url: &target.url,
        egress: Egress::new(target, context),
        headers: credentials.headers.clone(),
        sign_in: credentials.oauth.as_ref().map(|oauth| SignIn {
            oauth,
            cache_key: format!(
                "runner-mcp-proxy:{}:{}:{}",
                request.server_id, oauth.token_url, oauth.client_id
            ),
        }),
        user_agent: request
            .user_agent
            .clone()
            .unwrap_or_else(|| DEFAULT_USER_AGENT.to_string()),
        secrets,
        max_bytes: request.max_response_bytes,
        timeout: Duration::from_millis(timeout_ms),
        next_id: 1,
        session_id: None,
        handshake: None,
        sse_session: None,
        signing_in: Arc::default(),
    };
    let outcome = client.operate(request).await;
    client.close().await;
    outcome
}

impl Client<'_> {
    /// The operation the call asks for, on a session started for it.
    async fn operate(
        &mut self,
        request: &ProxyRequest,
    ) -> Result<(JsJson, &'static str), McpError> {
        let handshake = self.connect(request).await?;
        let transport = handshake.transport.as_str();
        let value = match request.operation {
            Operation::Initialize => Ok(handshake.to_json()),
            Operation::Ping => {
                self.request(request, "ping", JsJson::Object(Vec::new()))
                    .await?;
                Ok(JsJson::Object(Vec::new()))
            }
            Operation::ListTools => {
                let empty =
                    || JsJson::Object(vec![("tools".to_string(), JsJson::Array(Vec::new()))]);
                if !handshake.offers_tools {
                    return Ok((empty(), transport));
                }
                let params = request
                    .cursor()
                    .map(|cursor| vec![("cursor".to_string(), JsJson::String(cursor))])
                    .unwrap_or_default();
                let result = self
                    .request(request, "tools/list", JsJson::Object(params))
                    .await?;
                let tools = match field(&result, "tools") {
                    Some(JsJson::Array(tools)) => tools
                        .iter()
                        .filter(|tool| matches!(tool, JsJson::Object(_)))
                        .cloned()
                        .collect(),
                    _ => Vec::new(),
                };
                let mut page = vec![("tools".to_string(), JsJson::Array(tools))];
                if let Some(cursor) = read_text(field(&result, "nextCursor")) {
                    page.push(("nextCursor".to_string(), JsJson::String(cursor)));
                }
                mcp_proxy::kept_answer(JsJson::Object(page))
            }
            Operation::CallTool => {
                let result = self
                    .request(request, "tools/call", request.call_params())
                    .await?;
                match result {
                    JsJson::Object(_) => mcp_proxy::kept_answer(result),
                    _ => Ok(JsJson::Object(Vec::new())),
                }
            }
        }?;
        let final_transport = self
            .handshake
            .as_ref()
            .map(|h| h.transport.as_str())
            .unwrap_or(transport);
        Ok((value, final_transport))
    }

    /// The next JSON-RPC id.
    fn take_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// `redact`: `text` with each secret of at least four characters
    /// replaced, cut to `max_chars`.
    fn redact(&self, text: &str, max_chars: usize) -> String {
        let redacted = self
            .secrets
            .iter()
            .filter(|secret| utf16_len(secret) >= 4)
            .fold(text.to_string(), |text, secret| {
                text.replace(secret.as_str(), CLIENT_REDACTED)
            });
        match utf16_len(&redacted) > max_chars {
            true => format!("{}…", js_slice(&redacted, max_chars - 1)),
            false => redacted,
        }
    }

    /// `describeFailure` of a failure the client reports: its message
    /// redacted.
    fn described(&self, mut error: McpError) -> McpError {
        error.message = self.redact(&error.message, 1000);
        error
    }

    /// `buildHeaders`: the sign-in's headers, the User-Agent, then `own`.
    async fn headers(
        &mut self,
        own: Vec<(&str, String)>,
    ) -> Result<Vec<(String, String)>, McpError> {
        let mut headers = self.headers.clone();
        if let Some(sign_in) = &self.sign_in {
            let token = {
                let _asking = SigningIn::start(&self.signing_in);
                sign_in.access_token(&self.egress, self.timeout).await?
            };
            if !self.secrets.contains(&token) {
                self.secrets.push(token.clone());
            }
            // The token's header replaces one of the same name.
            headers.retain(|(name, _)| name != "Authorization");
            headers.push(("Authorization".to_string(), format!("Bearer {token}")));
        }
        headers.push(("User-Agent".to_string(), self.user_agent.clone()));
        headers.extend(
            own.into_iter()
                .map(|(name, value)| (name.to_string(), value)),
        );
        Ok(headers)
    }

    /// The session's headers (`getSessionHeaders`).
    fn session_headers(&self, protocol_version: &str) -> Vec<(&'static str, String)> {
        let mut headers = vec![("MCP-Protocol-Version", protocol_version.to_string())];
        if let Some(session) = &self.session_id {
            headers.push(("Mcp-Session-Id", session.clone()));
        }
        headers
    }

    /// Sends a POST of `body` with `own` headers, to be answered in JSON or
    /// an event stream.
    async fn post(
        &mut self,
        own: Vec<(&'static str, String)>,
        body: &JsJson,
    ) -> Result<Answer, McpError> {
        let mut headers = vec![
            ("Content-Type", "application/json".to_string()),
            ("Accept", ACCEPT.to_string()),
        ];
        headers.extend(own);
        let headers = self.headers(headers).await?;
        self.egress
            .send(
                reqwest::Method::POST,
                self.url,
                &headers,
                Some(js_json::json_stringify(body)),
                self.max_bytes,
            )
            .await
    }

    /// Node's `connect`: starts a Streamable HTTP session (falling back to
    /// HTTP+SSE on 4xx) within the call's timeout.
    async fn connect(&mut self, request: &ProxyRequest) -> Result<Handshake, McpError> {
        self.session_id = None;
        self.close_sse_session();
        let id = self.take_id();
        let deadline = tokio::time::Instant::now() + self.timeout;
        let signing_in = Arc::clone(&self.signing_in);
        let started = until(deadline, &signing_in, self.start_session(request, id)).await;
        let handshake = match started {
            Some(started) => match started {
                Ok(handshake) => handshake,
                Err(error) => {
                    self.close_sse_session();
                    return Err(self.described(error));
                }
            },
            None => {
                self.close_sse_session();
                return Err(timed_out());
            }
        };
        self.handshake = Some(handshake.clone());
        Ok(handshake)
    }

    /// Node's `startSession`: tries `startStreamableHttpSession`, and falls
    /// back to `startSseSession` when POST initialize is refused with a 4xx
    /// (other than 401/403).
    async fn start_session(
        &mut self,
        request: &ProxyRequest,
        id: u64,
    ) -> Result<Handshake, McpError> {
        let body = JsJson::Object(vec![
            ("jsonrpc".to_string(), JsJson::String("2.0".to_string())),
            ("id".to_string(), JsJson::Number(id as f64)),
            (
                "method".to_string(),
                JsJson::String("initialize".to_string()),
            ),
            ("params".to_string(), request.initialize_params()),
        ]);
        let mut answer = self.post(Vec::new(), &body).await?;
        match answer.status {
            401 | 403 => return Err(self.sign_in_refusal(answer).await),
            400..=499 => {
                let status = answer.status;
                drop(answer);
                return self.start_sse_session(request, status).await;
            }
            200..=299 => {}
            _ => return Err(self.http_failure(answer).await),
        }
        let session_id = read_text(Some(&JsJson::String(answer.header("mcp-session-id"))));
        let message = self.read_answer(&mut answer, id, true).await?;
        let handshake = read_handshake(
            self.read_result(&message)?,
            SessionTransport::StreamableHttp,
        )?;
        self.session_id = session_id;
        let notification = JsJson::Object(vec![
            ("jsonrpc".to_string(), JsJson::String("2.0".to_string())),
            (
                "method".to_string(),
                JsJson::String("notifications/initialized".to_string()),
            ),
        ]);
        let own = self.session_headers(&handshake.protocol_version);
        let answer = self.post(own, &notification).await?;
        match answer.status {
            401 | 403 => Err(self.sign_in_refusal(answer).await),
            200..=299 => Ok(handshake),
            _ => Err(self.http_failure(answer).await),
        }
    }

    /// Node's `startSseSession`: opens a `GET` `text/event-stream` on
    /// `self.url`, reads the `endpoint` event (enforcing same-origin), sends
    /// `initialize` and `notifications/initialized` over the SSE session, and
    /// keeps the GET stream open for subsequent requests.
    async fn start_sse_session(
        &mut self,
        request: &ProxyRequest,
        post_status: u16,
    ) -> Result<Handshake, McpError> {
        self.close_sse_session();
        let headers = self
            .headers(vec![("Accept", "text/event-stream".to_string())])
            .await?;
        let answer = self
            .egress
            .send(
                reqwest::Method::GET,
                self.url,
                &headers,
                None,
                MAX_SSE_STREAM_BYTES,
            )
            .await?;
        if matches!(answer.status, 401 | 403) {
            return Err(self.sign_in_refusal(answer).await);
        }
        let content_type = answer.header("content-type");
        if answer.status != 200 || !content_type.to_lowercase().contains("text/event-stream") {
            let named = match content_type.is_empty() {
                true => String::new(),
                false => format!(" ({})", self.redact(&content_type, 80)),
            };
            return Err(McpError::new(
                FailureKind::NotAnMcpServer,
                format!(
                    "The server did not answer as an MCP server: a POST of the InitializeRequest got HTTP {post_status}, and a GET for an event stream got HTTP {}{named}.",
                    answer.status
                ),
            )
            .with_status(answer.status));
        }

        let mut reader = SseReader::spawn(answer, self.max_bytes);
        let endpoint_raw = loop {
            match reader.rx.recv().await {
                Some(SseEvent::Endpoint(data)) => break data,
                Some(SseEvent::Messages(_)) => continue,
                Some(SseEvent::Closed(err)) => return Err(err),
                None => {
                    return Err(McpError::new(
                        FailureKind::Unreachable,
                        "The server closed its event stream.",
                    ));
                }
            }
        };
        let endpoint = self.resolve_sse_endpoint(&endpoint_raw)?;
        self.sse_session = Some(SseSession { endpoint, reader });

        let outcome: Result<Handshake, McpError> = async {
            let init_id = self.take_id();
            let message = self
                .request_over_sse(init_id, "initialize", &request.initialize_params())
                .await?;
            let handshake = read_handshake(self.read_result(&message)?, SessionTransport::Sse)?;
            let notification = JsJson::Object(vec![
                ("jsonrpc".to_string(), JsJson::String("2.0".to_string())),
                (
                    "method".to_string(),
                    JsJson::String("notifications/initialized".to_string()),
                ),
            ]);
            self.post_sse_message(&notification, self.max_bytes).await?;
            Ok(handshake)
        }
        .await;

        if outcome.is_err() {
            self.close_sse_session();
        }
        outcome
    }

    /// Node's `resolveSseEndpoint`: resolves the SSE `endpoint` event data
    /// against `self.url` and enforces same-origin so auth headers are never
    /// sent to a different host, scheme, or port.
    fn resolve_sse_endpoint(&self, data: &str) -> Result<url::Url, McpError> {
        let trimmed = js_trim(data);
        let endpoint = self.url.join(trimmed).map_err(|_| {
            McpError::new(
                FailureKind::NotAnMcpServer,
                "The server's event stream gave an address for its messages that is not a URL.",
            )
        })?;
        if !endpoint.origin().is_tuple() || endpoint.origin() != self.url.origin() {
            return Err(McpError::new(
                FailureKind::NotAnMcpServer,
                "The server asked OneUptime to send its messages to another host. OneUptime only sends them to the host of the URL you gave.",
            ));
        }
        Ok(endpoint)
    }

    /// Drops any open HTTP+SSE session, aborting its background reader task.
    fn close_sse_session(&mut self) {
        self.sse_session = None;
    }

    /// Node's `postSseMessage`: sends a JSON-RPC message to the validated SSE
    /// POST endpoint with auth headers and `Content-Type: application/json`.
    async fn post_sse_message(&mut self, body: &JsJson, max_bytes: usize) -> Result<(), McpError> {
        let endpoint = self
            .sse_session
            .as_ref()
            .map(|session| session.endpoint.clone())
            .ok_or_else(|| {
                McpError::new(
                    FailureKind::Unreachable,
                    "The server's event stream is closed.",
                )
            })?;
        let headers = self
            .headers(vec![("Content-Type", "application/json".to_string())])
            .await?;
        let answer = self
            .egress
            .send(
                reqwest::Method::POST,
                &endpoint,
                &headers,
                Some(js_json::json_stringify(body)),
                max_bytes,
            )
            .await?;
        match answer.status {
            401 | 403 => Err(self.sign_in_refusal(answer).await),
            200..=299 => Ok(()),
            _ => Err(self.http_failure(answer).await),
        }
    }

    /// Node's `requestOverSse`: POSTs a JSON-RPC request to the SSE endpoint
    /// and waits for the correlated JSON-RPC response on the open SSE stream,
    /// answering any server-initiated requests along the way.
    async fn request_over_sse(
        &mut self,
        id: u64,
        method: &str,
        params: &JsJson,
    ) -> Result<JsJson, McpError> {
        let body = JsJson::Object(vec![
            ("jsonrpc".to_string(), JsJson::String("2.0".to_string())),
            ("id".to_string(), JsJson::Number(id as f64)),
            ("method".to_string(), JsJson::String(method.to_string())),
            ("params".to_string(), params.clone()),
        ]);
        self.post_sse_message(&body, self.max_bytes).await?;
        let expected = id.to_string();
        loop {
            let next_event = match self.sse_session.as_mut() {
                Some(session) => session.reader.rx.recv().await,
                None => None,
            };
            match next_event {
                Some(SseEvent::Endpoint(_)) => continue,
                Some(SseEvent::Messages(messages)) => {
                    for message in messages {
                        if is_server_request(&message) {
                            self.reply_sse(&message).await;
                        } else if id_key(field(&message, "id")) == expected {
                            return Ok(message);
                        }
                    }
                }
                Some(SseEvent::Closed(err)) => {
                    self.close_sse_session();
                    self.handshake = None;
                    return Err(err);
                }
                None => {
                    self.close_sse_session();
                    self.handshake = None;
                    return Err(McpError::new(
                        FailureKind::Unreachable,
                        "The server closed its event stream.",
                    ));
                }
            }
        }
    }

    /// Replies to a server-initiated JSON-RPC request over the SSE POST
    /// endpoint within [`CLOSE_TIMEOUT`].
    async fn reply_sse(&mut self, message: &JsJson) {
        let Some(reply) = build_reply_message(message) else {
            return;
        };
        let _ = tokio::time::timeout(
            CLOSE_TIMEOUT,
            self.post_sse_message(&reply, MAX_SMALL_ANSWER_BYTES),
        )
        .await;
    }

    /// Node's `request`: `method` with `params` on the session, started
    /// again once if the server ended it.
    async fn request(
        &mut self,
        request: &ProxyRequest,
        method: &str,
        params: JsJson,
    ) -> Result<JsJson, McpError> {
        match self.request_once(method, &params).await {
            Err(Failure::SessionEnded) => {}
            Err(Failure::Mcp(error)) => return Err(error),
            Ok(result) => return Ok(result),
        }
        self.handshake = None;
        self.connect(request).await?;
        match self.request_once(method, &params).await {
            Ok(result) => Ok(result),
            Err(Failure::Mcp(error)) => Err(error),
            Err(Failure::SessionEnded) => {
                self.handshake = None;
                Err(McpError::new(
                    FailureKind::ServerError,
                    "The server ended the session again as soon as it was started (HTTP 404).",
                )
                .with_status(404))
            }
        }
    }

    /// Node's `requestOnce`, within the call's timeout.
    async fn request_once(&mut self, method: &str, params: &JsJson) -> Result<JsJson, Failure> {
        let id = self.take_id();
        let deadline = tokio::time::Instant::now() + self.timeout;
        let signing_in = Arc::clone(&self.signing_in);
        match until(deadline, &signing_in, self.exchange(id, method, params)).await {
            Some(Err(Failure::Mcp(error))) => Err(Failure::Mcp(self.described(error))),
            Some(outcome) => outcome,
            None => Err(Failure::Mcp(timed_out())),
        }
    }

    /// One request and its answer.
    async fn exchange(
        &mut self,
        id: u64,
        method: &str,
        params: &JsJson,
    ) -> Result<JsJson, Failure> {
        if matches!(
            self.handshake.as_ref().map(|h| h.transport),
            Some(SessionTransport::Sse)
        ) {
            let message = self.request_over_sse(id, method, params).await?;
            return Ok(self.read_result(&message)?.unwrap_or(JsJson::Null));
        }
        let body = JsJson::Object(vec![
            ("jsonrpc".to_string(), JsJson::String("2.0".to_string())),
            ("id".to_string(), JsJson::Number(id as f64)),
            ("method".to_string(), JsJson::String(method.to_string())),
            ("params".to_string(), params.clone()),
        ]);
        let protocol_version = self
            .handshake
            .as_ref()
            .map(|handshake| handshake.protocol_version.clone())
            .unwrap_or_default();
        let own = self.session_headers(&protocol_version);
        let mut answer = self.post(own, &body).await?;
        if answer.status == 404 && self.session_id.is_some() {
            return Err(Failure::SessionEnded);
        }
        match answer.status {
            401 | 403 => return Err(self.sign_in_refusal(answer).await.into()),
            200..=299 => {}
            _ => return Err(self.http_failure(answer).await.into()),
        }
        let message = self.read_answer(&mut answer, id, false).await?;
        Ok(self.read_result(&message)?.unwrap_or(JsJson::Null))
    }

    /// Node's `readStreamableAnswer`: the server's answer to request `id`.
    async fn read_answer(
        &mut self,
        answer: &mut Answer,
        id: u64,
        is_initialize: bool,
    ) -> Result<JsJson, McpError> {
        let content_type = answer.header("content-type").to_lowercase();
        let expected = id.to_string();
        if content_type.contains("text/event-stream") {
            let mut parser = SseParser::new(self.max_bytes);
            while let Some(chunk) = answer.chunk().await? {
                for (event, data) in parser.push(&chunk)? {
                    if event != "message" {
                        continue;
                    }
                    for message in read_messages(&data)? {
                        if is_server_request(&message) {
                            self.reply(&message).await;
                        } else if id_key(field(&message, "id")) == expected {
                            return Ok(message);
                        }
                    }
                }
            }
            return Err(McpError::new(
                FailureKind::NotAnMcpServer,
                "The server closed its event stream before it answered.",
            ));
        }
        if content_type.contains("json") {
            let body = answer.text().await?;
            return read_messages(&body)?
                .into_iter()
                .find(|message| {
                    !is_server_request(message) && id_key(field(message, "id")) == expected
                })
                .ok_or_else(|| {
                    McpError::new(
                        FailureKind::NotAnMcpServer,
                        "The server's answer did not answer the request.",
                    )
                });
        }
        let named = match content_type.is_empty() {
            true => "no content type".to_string(),
            false => self.redact(&content_type, 80),
        };
        Err(McpError::new(
            FailureKind::NotAnMcpServer,
            match is_initialize {
                true => format!("The server answered the InitializeRequest with {named}, not JSON or an event stream, so it is not an MCP server."),
                false => format!("The server answered with {named}, not JSON or an event stream."),
            },
        ))
    }

    /// Node's `replyStreamable`: a server's own request answered, `ping`
    /// with an empty result and anything else as a method not found. A
    /// notification is not answered, nor is the reply's fate awaited longer
    /// than closing a session is.
    async fn reply(&mut self, message: &JsJson) {
        let Some(reply) = build_reply_message(message) else {
            return;
        };
        let own = match self
            .handshake
            .as_ref()
            .map(|handshake| handshake.protocol_version.clone())
        {
            Some(version) => self.session_headers(&version),
            None => Vec::new(),
        };
        let max_bytes = std::mem::replace(&mut self.max_bytes, MAX_SMALL_ANSWER_BYTES);
        let _ = tokio::time::timeout(CLOSE_TIMEOUT, self.post(own, &reply)).await;
        self.max_bytes = max_bytes;
    }

    /// Node's `readResult`: the message's result, or the server's error.
    fn read_result(&self, message: &JsJson) -> Result<Option<JsJson>, McpError> {
        let Some(error @ JsJson::Object(_)) = field(message, "error") else {
            return Ok(field(message, "result").cloned());
        };
        let rpc_code = match field(error, "code") {
            Some(JsJson::Number(code)) => Some(*code),
            _ => None,
        };
        let code = rpc_code
            .map(|code| format!(" (code {})", js_json::js_number_text(code)))
            .unwrap_or_default();
        let message =
            read_text(field(error, "message")).unwrap_or_else(|| "Unknown error".to_string());
        Err(McpError {
            kind: FailureKind::ServerError,
            message: format!(
                "The server answered with an error{code}: {}",
                self.redact(&message, 500)
            ),
            status: None,
            rpc_code,
        })
    }

    /// Node's `readErrorExcerpt`: what an error answer says, its JSON-RPC
    /// error's message when it has one.
    async fn error_excerpt(&self, mut answer: Answer) -> String {
        let mut body = Vec::new();
        while utf16_len(&String::from_utf8_lossy(&body)) < MAX_ERROR_EXCERPT_CHARS {
            match answer.chunk().await {
                Ok(Some(chunk)) => body.extend_from_slice(&chunk),
                _ => break,
            }
        }
        let text = String::from_utf8_lossy(&body);
        let trimmed = js_trim(&text);
        let parsed = js_json::parse(trimmed, mcp_proxy::MAX_ANSWER_DEPTH);
        let message = parsed
            .as_ref()
            .and_then(|parsed| field(parsed, "error"))
            .and_then(|error| read_text(field(error, "message")));
        self.redact(
            message.as_deref().unwrap_or(trimmed),
            MAX_ERROR_EXCERPT_CHARS,
        )
    }

    /// Node's `describeSignInRefusal`.
    async fn sign_in_refusal(&self, answer: Answer) -> McpError {
        let status = answer.status;
        let asks_for_oauth = answer
            .header("www-authenticate")
            .to_lowercase()
            .contains("resource_metadata");
        let excerpt = self.error_excerpt(answer).await;
        let said = match excerpt.is_empty() {
            true => ".".to_string(),
            false => format!(": {excerpt}"),
        };
        let hint = match asks_for_oauth {
            true => " It asks for an OAuth sign-in in a browser, which OneUptime cannot do for an unattended investigation. Use a bearer token or custom headers it accepts, or OAuth client credentials.",
            false => "",
        };
        McpError::new(
            FailureKind::SignInRefused,
            format!("The server refused the sign-in (HTTP {status}){said}{hint}"),
        )
        .with_status(status)
    }

    /// Node's `describeHttpFailure`.
    async fn http_failure(&self, answer: Answer) -> McpError {
        let status = answer.status;
        let excerpt = self.error_excerpt(answer).await;
        let said = match excerpt.is_empty() {
            true => ".".to_string(),
            false => format!(": {excerpt}"),
        };
        let kind = match status >= 500 {
            true => FailureKind::ServerError,
            false => FailureKind::NotAnMcpServer,
        };
        McpError::new(
            kind,
            format!("The server answered with HTTP {status}{said}"),
        )
        .with_status(status)
    }

    /// Node's `close`: closes any open SSE stream, and ends a Streamable HTTP
    /// session with a DELETE whose answer is not waited for longer than
    /// [`CLOSE_TIMEOUT`].
    async fn close(&mut self) {
        self.close_sse_session();
        let (Some(handshake), Some(session)) = (self.handshake.take(), self.session_id.take())
        else {
            return;
        };
        if handshake.transport != SessionTransport::StreamableHttp {
            return;
        }
        let ending = async {
            let headers = self
                .headers(vec![
                    ("Mcp-Session-Id", session),
                    ("MCP-Protocol-Version", handshake.protocol_version),
                ])
                .await?;
            self.egress
                .send(
                    reqwest::Method::DELETE,
                    self.url,
                    &headers,
                    None,
                    MAX_SMALL_ANSWER_BYTES,
                )
                .await
        };
        let _ = tokio::time::timeout(CLOSE_TIMEOUT, ending).await;
    }
}

/// Builds a JSON-RPC reply to a server-initiated request (`ping` -> `{}`,
/// anything else -> `-32601 Method not found`). Returns `None` for
/// notifications (no non-null `id`).
fn build_reply_message(message: &JsJson) -> Option<JsJson> {
    let id = field(message, "id").filter(|id| **id != JsJson::Null)?;
    let outcome = match field(message, "method") {
        Some(JsJson::String(method)) if method == "ping" => {
            ("result".to_string(), JsJson::Object(Vec::new()))
        }
        _ => (
            "error".to_string(),
            JsJson::Object(vec![
                ("code".to_string(), JsJson::Number(-32601.0)),
                (
                    "message".to_string(),
                    JsJson::String("Method not found".to_string()),
                ),
            ]),
        ),
    };
    Some(JsJson::Object(vec![
        ("jsonrpc".to_string(), JsJson::String("2.0".to_string())),
        ("id".to_string(), id.clone()),
        outcome,
    ]))
}

/// A token request under way, until dropped (`Client::signing_in`).
struct SigningIn<'a>(&'a AtomicBool);

impl<'a> SigningIn<'a> {
    fn start(flag: &'a AtomicBool) -> Self {
        flag.store(true, Ordering::SeqCst);
        Self(flag)
    }
}

impl Drop for SigningIn<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// What `work` comes to by `deadline`, or `None`, as Node's session and
/// request timers abort a request: they abort the request's own signal, not
/// the sign-in's token request (`signing_in`), which has a timeout of its
/// own. So past the deadline, a token request under way runs to its own
/// end, and its failure is the one described.
async fn until<T>(
    deadline: tokio::time::Instant,
    signing_in: &AtomicBool,
    work: impl Future<Output = T>,
) -> Option<T> {
    let mut work = std::pin::pin!(work);
    let mut passed = std::pin::pin!(tokio::time::sleep_until(deadline));
    std::future::poll_fn(|cx| {
        if let Poll::Ready(done) = work.as_mut().poll(cx) {
            return Poll::Ready(Some(done));
        }
        if passed.as_mut().poll(cx).is_pending() || signing_in.load(Ordering::SeqCst) {
            return Poll::Pending;
        }
        Poll::Ready(None)
    })
    .await
}

/// The failure of a request the server did not answer in time.
fn timed_out() -> McpError {
    McpError::new(FailureKind::TimedOut, "The server did not answer in time.")
}

/// Node's `readHandshake`: what the server's `initialize` result says.
fn read_handshake(
    result: Option<JsJson>,
    transport: SessionTransport,
) -> Result<Handshake, McpError> {
    let result = result.unwrap_or(JsJson::Null);
    let Some(JsJson::String(protocol_version)) = field(&result, "protocolVersion") else {
        return Err(McpError::new(
            FailureKind::NotAnMcpServer,
            "The server answered the InitializeRequest without a protocol version, so it is not an MCP server OneUptime can use.",
        ));
    };
    let server_info = field(&result, "serverInfo")
        .cloned()
        .unwrap_or(JsJson::Null);
    let offers_tools = match field(&result, "capabilities") {
        Some(capabilities @ JsJson::Object(_)) => {
            matches!(field(capabilities, "tools"), Some(JsJson::Object(_)))
        }
        _ => true,
    };
    let text = |value: Option<&JsJson>, max: usize| {
        read_text(value).map(|text| js_slice(&text, max).to_string())
    };
    Ok(Handshake {
        transport,
        protocol_version: js_slice(protocol_version, 40).to_string(),
        offers_tools,
        server_name: text(field(&server_info, "name"), 200),
        server_title: text(field(&server_info, "title"), 200),
        server_version: text(field(&server_info, "version"), 60),
        instructions: text(field(&result, "instructions"), 4000),
    })
}

/// How a client authenticates to the token URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClientAuth {
    /// HTTP Basic, the client ID and secret URI-encoded.
    Basic,
    /// The client ID and secret in the form.
    Post,
}

/// A token the Runner holds, and until when.
#[derive(Clone)]
struct CachedToken {
    access_token: String,
    expires_at: Instant,
}

/// The cached OAuth access token is a secret and never printed in `{:?}` output.
impl std::fmt::Debug for CachedToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CachedToken")
            .field("access_token_set", &!self.access_token.is_empty())
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

/// The tokens the Runner holds, by server and client, and how each token
/// URL took a client's credentials; kept for as long as the Runner runs,
/// as Node keeps them.
fn token_cache() -> &'static Mutex<HashMap<String, CachedToken>> {
    static CACHE: OnceLock<Mutex<HashMap<String, CachedToken>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

fn client_auth_cache() -> &'static Mutex<HashMap<String, ClientAuth>> {
    static CACHE: OnceLock<Mutex<HashMap<String, ClientAuth>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Why a token request failed: the token URL refused the client's way of
/// authenticating (the other is tried), or anything else.
enum TokenFailure {
    ClientAuthRefused(McpError),
    Other(McpError),
}

/// Node's `McpSignIn` for OAuth client credentials.
struct SignIn<'a> {
    oauth: &'a OAuthClient,
    cache_key: String,
}

impl SignIn<'_> {
    /// Node's `getAccessToken`: a held token not about to expire, or a new
    /// one, asked for the way this token URL last took, else Basic first.
    async fn access_token(
        &self,
        egress: &Egress<'_>,
        timeout: Duration,
    ) -> Result<String, McpError> {
        let cached = token_cache().lock().get(&self.cache_key).cloned();
        if let Some(token) =
            cached.filter(|token| token.expires_at > Instant::now() + TOKEN_REFRESH_MARGIN)
        {
            return Ok(token.access_token);
        }
        let known = client_auth_cache()
            .lock()
            .get(self.oauth.token_url.as_str())
            .copied();
        let first = known.unwrap_or(ClientAuth::Basic);
        let token = match self.request_token(first, egress, timeout).await {
            Ok(token) => token,
            Err(TokenFailure::Other(error)) => return Err(error),
            Err(TokenFailure::ClientAuthRefused(_)) => {
                let second = match first {
                    ClientAuth::Basic => ClientAuth::Post,
                    ClientAuth::Post => ClientAuth::Basic,
                };
                let token = self.request_token(second, egress, timeout).await.map_err(
                    |(TokenFailure::ClientAuthRefused(error) | TokenFailure::Other(error))| error,
                )?;
                client_auth_cache()
                    .lock()
                    .insert(self.oauth.token_url.to_string(), second);
                token
            }
        };
        let mut cache = token_cache().lock();
        // A full cache starts again empty, as Node's does.
        let full = cache.len() >= MAX_CACHED_TOKENS;
        cache.retain(|_, _| !full);
        cache.insert(self.cache_key.clone(), token.clone());
        Ok(token.access_token)
    }

    /// Node's `requestToken`.
    async fn request_token(
        &self,
        method: ClientAuth,
        egress: &Egress<'_>,
        timeout: Duration,
    ) -> Result<CachedToken, TokenFailure> {
        let oauth = self.oauth;
        let (headers, form) = token_request(oauth, method);
        let unreached = |error: McpError| {
            let kind = match error.kind {
                FailureKind::AddressNotAllowed => FailureKind::AddressNotAllowed,
                _ => FailureKind::TokenRequestFailed,
            };
            TokenFailure::Other(McpError::new(
                kind,
                format!("The token URL could not be reached: {}", error.message),
            ))
        };
        let deadline = tokio::time::Instant::now() + timeout;
        let sent = egress.send(
            reqwest::Method::POST,
            &oauth.token_url,
            &headers,
            Some(form),
            MAX_TOKEN_RESPONSE_BYTES,
        );
        let mut answer = match tokio::time::timeout_at(deadline, sent).await {
            Ok(answer) => answer.map_err(unreached)?,
            Err(_) => return Err(unreached(timed_out())),
        };
        let body = match tokio::time::timeout_at(deadline, answer.text()).await {
            Ok(body) => body.map_err(unreached)?,
            Err(_) => {
                return Err(TokenFailure::Other(McpError::new(
                    FailureKind::TimedOut,
                    "The token URL did not answer in time.",
                )))
            }
        };
        let json = js_json::parse(&body, mcp_proxy::MAX_ANSWER_DEPTH).unwrap_or(JsJson::Null);
        let status = answer.status;
        if !(200..300).contains(&status) {
            let code = match field(&json, "error") {
                Some(JsJson::String(code)) => js_slice(code, 100).to_string(),
                _ => String::new(),
            };
            let named = match code.is_empty() {
                true => String::new(),
                false => format!(", {code}"),
            };
            let refused_client = matches!(status, 400 | 401)
                && [
                    "invalid_client",
                    "unauthorized_client",
                    "invalid_request",
                    "",
                ]
                .contains(&code.as_str());
            if refused_client {
                return Err(TokenFailure::ClientAuthRefused(McpError::new(
                    FailureKind::TokenRequestFailed,
                    format!(
                        "The token URL refused the client ID and secret (HTTP {status}{named})."
                    ),
                )));
            }
            return Err(TokenFailure::Other(
                McpError::new(
                    FailureKind::TokenRequestFailed,
                    format!("The token URL refused the request (HTTP {status}{named})."),
                )
                .with_status(status),
            ));
        }
        let Some(access_token) = read_text(field(&json, "access_token")) else {
            return Err(TokenFailure::Other(McpError::new(
                FailureKind::TokenRequestFailed,
                "The token URL answered without an access token.",
            )));
        };
        let expires_in = match field(&json, "expires_in") {
            Some(JsJson::Number(seconds)) => *seconds,
            Some(JsJson::String(seconds)) => js_number_of(seconds),
            _ => f64::NAN,
        };
        let lifetime = match expires_in.is_finite() && expires_in > 0.0 {
            true => Duration::from_secs_f64(expires_in.min(MAX_TOKEN_LIFETIME_SECS)),
            false => DEFAULT_TOKEN_LIFETIME,
        };
        Ok(CachedToken {
            access_token,
            expires_at: Instant::now() + lifetime,
        })
    }
}

/// The headers and form of a token request authenticated by `method`.
fn token_request(oauth: &OAuthClient, method: ClientAuth) -> (Vec<(String, String)>, String) {
    let mut form = url::form_urlencoded::Serializer::new(String::new());
    form.append_pair("grant_type", "client_credentials");
    for (name, value) in [("scope", &oauth.scope), ("audience", &oauth.audience)] {
        if let Some(value) = value {
            form.append_pair(name, value);
        }
    }
    let mut headers = vec![
        (
            "Content-Type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        ),
        ("Accept".to_string(), "application/json".to_string()),
    ];
    match method {
        ClientAuth::Basic => {
            let pair = format!(
                "{}:{}",
                encode_uri_component(&oauth.client_id),
                encode_uri_component(&oauth.client_secret)
            );
            let encoded = base64::engine::general_purpose::STANDARD.encode(pair);
            headers.push(("Authorization".to_string(), format!("Basic {encoded}")));
        }
        ClientAuth::Post => {
            form.append_pair("client_id", &oauth.client_id);
            form.append_pair("client_secret", &oauth.client_secret);
        }
    }
    (headers, form.finish())
}

/// `Number(text)` of a decimal number written as text: blank is 0, and
/// anything that is not a decimal number is NaN.
fn js_number_of(text: &str) -> f64 {
    let trimmed = js_trim(text);
    if trimmed.is_empty() {
        return 0.0;
    }
    let decimal = trimmed
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E'));
    match decimal {
        true => trimmed.parse().unwrap_or(f64::NAN),
        false => f64::NAN,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A refusal's reason, and whether a private network decided it.
    type Judged = Option<(&'static str, bool)>;

    /// `DataSourceEgressGuard.checkAddress` of each address, blocking
    /// private networks and not.
    const NODE_VERDICTS: &[(&str, bool, Judged)] = &[
        ("255.255.255.255", true, Some(("broadcast address", false))),
        ("255.255.255.255", false, Some(("broadcast address", false))),
        ("127.0.0.5", true, Some(("loopback address", false))),
        ("127.0.0.5", false, Some(("loopback address", false))),
        (
            "169.254.10.1",
            true,
            Some(("link-local address (cloud metadata range)", false)),
        ),
        (
            "169.254.10.1",
            false,
            Some(("link-local address (cloud metadata range)", false)),
        ),
        (
            "100.100.100.200",
            true,
            Some(("cloud metadata address", false)),
        ),
        (
            "100.100.100.200",
            false,
            Some(("cloud metadata address", false)),
        ),
        (
            "168.63.129.16",
            true,
            Some(("cloud platform metadata address", false)),
        ),
        (
            "168.63.129.16",
            false,
            Some(("cloud platform metadata address", false)),
        ),
        ("192.0.0.192", true, Some(("cloud metadata address", false))),
        (
            "192.0.0.192",
            false,
            Some(("cloud metadata address", false)),
        ),
        ("0.1.2.3", true, Some(("unspecified address", false))),
        ("0.1.2.3", false, Some(("unspecified address", false))),
        ("224.0.0.1", true, Some(("multicast address", false))),
        ("224.0.0.1", false, Some(("multicast address", false))),
        ("240.0.0.1", true, Some(("reserved address", false))),
        ("240.0.0.1", false, Some(("reserved address", false))),
        ("10.9.8.7", true, Some(("private network address", true))),
        ("10.9.8.7", false, None),
        ("172.16.0.1", true, Some(("private network address", true))),
        ("172.16.0.1", false, None),
        ("172.32.0.1", true, None),
        ("172.32.0.1", false, None),
        ("192.168.0.1", true, Some(("private network address", true))),
        ("192.168.0.1", false, None),
        (
            "100.64.0.1",
            true,
            Some(("carrier-grade NAT address", true)),
        ),
        ("100.64.0.1", false, None),
        (
            "192.0.0.7",
            true,
            Some(("IETF protocol assignment address", true)),
        ),
        ("192.0.0.7", false, None),
        ("198.18.0.1", true, Some(("benchmarking address", true))),
        ("198.18.0.1", false, None),
        ("192.0.2.1", true, Some(("documentation address", true))),
        ("192.0.2.1", false, None),
        ("198.51.100.1", true, Some(("documentation address", true))),
        ("198.51.100.1", false, None),
        ("203.0.113.1", true, Some(("documentation address", true))),
        ("203.0.113.1", false, None),
        ("8.8.8.8", true, None),
        ("8.8.8.8", false, None),
        (
            "::ffff:10.0.0.1",
            true,
            Some(("private network address", true)),
        ),
        ("::ffff:10.0.0.1", false, None),
        ("64:ff9b::7f00:1", true, Some(("loopback address", false))),
        ("64:ff9b::7f00:1", false, Some(("loopback address", false))),
        ("::", true, Some(("unspecified address", false))),
        ("::", false, Some(("unspecified address", false))),
        ("::1", true, Some(("loopback address", false))),
        ("::1", false, Some(("loopback address", false))),
        (
            "fd00:ec2::254",
            true,
            Some(("cloud metadata address", false)),
        ),
        (
            "fd00:ec2::254",
            false,
            Some(("cloud metadata address", false)),
        ),
        (
            "fd20:ce::254",
            true,
            Some(("cloud metadata address", false)),
        ),
        (
            "fd20:ce::254",
            false,
            Some(("cloud metadata address", false)),
        ),
        (
            "64:ff9b:1::1",
            true,
            Some(("IPv4 translation address", false)),
        ),
        (
            "64:ff9b:1::1",
            false,
            Some(("IPv4 translation address", false)),
        ),
        (
            "::ffff:0:a00:1",
            true,
            Some(("IPv4 translation address", false)),
        ),
        (
            "::ffff:0:a00:1",
            false,
            Some(("IPv4 translation address", false)),
        ),
        ("::10.0.0.1", true, Some(("private network address", true))),
        ("::10.0.0.1", false, None),
        ("::7f00:1", true, Some(("loopback address", false))),
        ("::7f00:1", false, Some(("loopback address", false))),
        (
            "2002:a00:1::",
            true,
            Some(("private network address", true)),
        ),
        ("2002:a00:1::", false, None),
        ("2002:808:808::", true, None),
        ("2002:808:808::", false, None),
        (
            "2001:0:a00:1::f5ff:fffe",
            true,
            Some(("private network address", true)),
        ),
        ("2001:0:a00:1::f5ff:fffe", false, None),
        (
            "2001:0:808:808::80f7:f7f7",
            true,
            Some(("loopback address", false)),
        ),
        (
            "2001:0:808:808::80f7:f7f7",
            false,
            Some(("loopback address", false)),
        ),
        (
            "2001:0:808:808::f5ff:fffe",
            true,
            Some(("private network address", true)),
        ),
        ("2001:0:808:808::f5ff:fffe", false, None),
        ("fe80::1", true, Some(("link-local address", false))),
        ("fe80::1", false, Some(("link-local address", false))),
        ("ff02::1", true, Some(("multicast address", false))),
        ("ff02::1", false, Some(("multicast address", false))),
        ("fc00::1", true, Some(("private network address", true))),
        ("fc00::1", false, None),
        ("fec0::1", true, Some(("private network address", true))),
        ("fec0::1", false, None),
        ("2001:db8::1", true, Some(("documentation address", true))),
        ("2001:db8::1", false, None),
        ("2606:4700::1111", true, None),
        ("2606:4700::1111", false, None),
    ];

    #[test]
    fn a_certificate_for_another_host_is_refused_as_nodes_transport_refuses_it(
    ) -> Result<(), rustls::pki_types::InvalidDnsNameError> {
        // Reachable only with a certificate the web PKI trusts, so made here
        // as rustls makes it.
        let refused =
            rustls::Error::InvalidCertificate(rustls::CertificateError::NotValidForNameContext {
                expected: rustls::pki_types::ServerName::try_from("localhost")?.to_owned(),
                presented: vec!["DnsName(\"other.test\")".to_string()],
            });
        let wrapped = std::io::Error::new(std::io::ErrorKind::InvalidData, refused);
        // What Node's describeConnectionError said of it.
        assert_eq!(
            connection_failure(&wrapped).message,
            "The server's TLS certificate was not accepted (ERR_TLS_CERT_ALTNAME_INVALID)."
        );
        Ok(())
    }

    #[test]
    fn an_address_is_judged_as_nodes_egress_guard_judges_it() -> Result<(), std::net::AddrParseError>
    {
        for (address, block_private, expected) in NODE_VERDICTS {
            let verdict = address_verdict(address.parse()?, *block_private)
                .map(|verdict| (verdict.reason, verdict.private_network));
            assert_eq!(verdict, *expected, "{address} {block_private}");
        }
        Ok(())
    }
}
