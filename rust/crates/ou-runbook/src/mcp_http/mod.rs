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

mod client;
mod oauth;

pub(crate) use client::run;

use std::collections::HashMap;
use std::error::Error as StdError;
use std::future::Future;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::task::Poll;
use std::time::{Duration, Instant};

use base64::Engine as _;
use bytes::Bytes;
use ou_http_kit::egress::{check_address, ip_literal, BlockedAddress};
use ou_http_kit::{
    causes, certificate_name_mismatch, certificate_problem, node_tls_config_with,
    pinned_client_direct, AllowlistEntry, CertificateCheck, CertificateProblem, NameMismatch,
    ProxyConfig, TrustRoots,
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

    /// Why `ip` is not reached, unless the allowlist lets it through.
    fn blocked(&self, ip: IpAddr) -> Option<BlockedAddress> {
        match self.allowlist.iter().any(|entry| entry.matches_ip(ip)) {
            true => None,
            false => check_address(ip, self.block_private),
        }
    }

    /// Node's `assertHostnameAllowed`: the addresses `host` may be reached
    /// at, all of them allowed.
    async fn addresses(&self, host: &str, port: u16) -> Result<Vec<IpAddr>, McpError> {
        let bare = host.trim_start_matches('[').trim_end_matches(']');
        if let Some(ip) = ip_literal(bare) {
            return match self.blocked(ip) {
                Some(blocked) => Err(McpError::new(
                    FailureKind::AddressNotAllowed,
                    format!(
                        "{TARGET_LABEL} host {bare} is not allowed: {}.",
                        blocked.reason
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
            .find_map(|ip| self.blocked(*ip).map(|blocked| (ip, blocked)));
        match refused {
            Some(_) if !self.include_detail => Err(unreachable()),
            Some((ip, blocked)) => Err(McpError::new(
                FailureKind::AddressNotAllowed,
                format!(
                    "{TARGET_LABEL} host {bare} resolves to {ip}, which is not allowed: {}.",
                    blocked.reason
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
        let mut builder = node_tls_config_with(CertificateCheck::of_process(), self.trust_roots)
            .into_iter()
            .fold(
                reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()),
                |builder, tls| tls.onto(builder),
            );
        let proxy = self.proxies.proxy_for(url).map_err(|problem| {
            let words = format!("Could not reach the server: {problem}");
            McpError::new(FailureKind::Unreachable, words)
        })?;
        builder = match proxy.and_then(|proxy| reqwest::Proxy::all(proxy).ok()) {
            Some(proxy) => builder.proxy(proxy),
            None if is_name => pinned_client_direct(builder, &host, addresses),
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
        // Node's ECONNRESET and EPIPE: the connection closed before the
        // answer's head or all of its body came.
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

#[cfg(test)]
mod tests {
    use super::*;
    use ou_http_kit::node_tls_config_trusting;
    use ou_tls::testing::{Certificate, Server, Speaks, TestError, UsedBy, Wanted, HOST};
    use tokio::net::TcpStream;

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
}
