//! OneUptime's client of a project's MCP server (Node's `McpClient`, adapted from the Runner's
//! port in `ou-runbook`): a Streamable HTTP session, or a legacy HTTP+SSE one (protocol
//! 2024-11-05) when the server refuses the first, every request through the egress check
//! ([`McpEgress`]), signed in as the server's settings say ([`SignIn`]), within Node's
//! timeouts, and every failure described in Node's words.

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::task::AbortHandle;

use super::egress::{Answer, McpEgress};
use super::error::{FailureKind, McpError, JSON_RPC_METHOD_NOT_FOUND};
use super::js_json::{self, field, js_slice, utf16_len, JsJson};
use super::limits::{MAX_EXTERNAL_MCP_SERVER_TOOLS, MAX_EXTERNAL_MCP_SERVER_TOOL_PAGES};
use super::runner_proxy::ProxyTransportMode;
use super::settings::js_trim;
use super::sign_in::SignIn;
use super::sse::SseParser;
use super::tool::{read_mcp_tool_description, read_text, McpToolList};

/// The MCP revision OneUptime asks for (`MCP_CLIENT_PROTOCOL_VERSION`).
pub(crate) const CLIENT_PROTOCOL_VERSION: &str = "2025-11-25";
/// What a request says it reads.
const ACCEPT: &str = "application/json, text/event-stream";
/// How long closing a session, or answering the server's own request, may take
/// (`CLOSE_TIMEOUT_MS`).
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);
/// How much of an error answer is told (`MAX_ERROR_EXCERPT_CHARS`).
const MAX_ERROR_EXCERPT_CHARS: usize = 300;
/// How much a legacy event stream may carry in all (`MAX_SSE_STREAM_BYTES`).
const MAX_SSE_STREAM_BYTES: usize = 64 * 1024 * 1024;
/// How much of the answer to a reply or a DELETE is read.
const MAX_SMALL_ANSWER_BYTES: usize = 1024;
/// What a secret is replaced with (`REDACTED`).
const CLIENT_REDACTED: &str = "[redacted]";
/// How deep an answer is read.
pub(crate) const MAX_ANSWER_DEPTH: usize = 1_000;

/// How a session reaches the server (`ExternalMcpServerTransport`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpTransport {
    /// Streamable HTTP.
    StreamableHttp,
    /// Legacy HTTP+SSE.
    Sse,
}

impl McpTransport {
    /// The transport's name, as the row keeps it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::StreamableHttp => "StreamableHttp",
            Self::Sse => "Sse",
        }
    }

    /// Its title, as a person reads it (`EXTERNAL_MCP_SERVER_TRANSPORT_TITLES`).
    pub const fn title(self) -> &'static str {
        match self {
            Self::StreamableHttp => "Streamable HTTP",
            Self::Sse => "SSE",
        }
    }
}

/// Who OneUptime says it is to the server (`McpClientInfo`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientInfo {
    /// `oneuptime-ai`.
    pub name: String,
    /// OneUptime's version.
    pub version: String,
    /// `OneUptime AI`.
    pub title: Option<String>,
}

impl ClientInfo {
    /// The `clientInfo` of an InitializeRequest.
    pub(crate) fn to_json(&self) -> JsJson {
        let mut info = vec![
            ("name".to_string(), JsJson::String(self.name.clone())),
            ("version".to_string(), JsJson::String(self.version.clone())),
        ];
        if let Some(title) = self.title.as_ref().filter(|title| !title.is_empty()) {
            info.push(("title".to_string(), JsJson::String(title.clone())));
        }
        JsJson::Object(info)
    }
}

/// What the server said it is (`McpServerHandshake`).
#[derive(Debug, Clone, PartialEq)]
pub struct McpServerHandshake {
    /// How the session reaches it.
    pub transport: McpTransport,
    /// How its Runner reaches it, when it is reached through one.
    pub proxy_transport_mode: Option<ProxyTransportMode>,
    /// The MCP revision it speaks.
    pub protocol_version: String,
    /// Whether it offers tools.
    pub offers_tools: bool,
    /// Its name.
    pub server_name: Option<String>,
    /// Its title.
    pub server_title: Option<String>,
    /// Its version.
    pub server_version: Option<String>,
    /// What it says of itself.
    pub instructions: Option<String>,
}

/// `McpClient.redact`: each secret of at least four characters replaced, in the order given
/// (an exact replacement of every occurrence), then the text cut to `max_chars`.
pub(crate) fn redact_with(text: &str, secrets: &[String], max_chars: usize) -> String {
    let redacted = secrets
        .iter()
        .filter(|secret| utf16_len(secret) >= 4)
        .fold(text.to_string(), |text, secret| {
            text.replace(secret.as_str(), CLIENT_REDACTED)
        });
    match utf16_len(&redacted) > max_chars {
        true => format!("{}…", js_slice(&redacted, max_chars.saturating_sub(1))),
        false => redacted,
    }
}

/// Events of the reader draining a legacy event stream.
enum SseEvent {
    Endpoint(String),
    Messages(Vec<JsJson>),
    Closed(McpError),
}

/// The task reading a legacy event stream: dropping it stops the task and closes the stream.
struct SseReader {
    rx: mpsc::UnboundedReceiver<SseEvent>,
    abort_handle: AbortHandle,
}

impl SseReader {
    fn spawn(mut answer: Answer, max_event_chars: usize) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let handle = ou_runtime::requests::spawn(async move {
            let mut parser = SseParser::new(max_event_chars);
            loop {
                let chunk = match answer.chunk().await {
                    Ok(Some(chunk)) => chunk,
                    Ok(None) => {
                        let _ = tx.send(SseEvent::Closed(McpError::new(
                            FailureKind::Unreachable,
                            "The server closed its event stream.",
                        )));
                        return;
                    }
                    Err(error) => {
                        let _ = tx.send(SseEvent::Closed(error));
                        return;
                    }
                };
                let events = match parser.push(&chunk) {
                    Ok(events) => events,
                    Err(error) => {
                        let _ = tx.send(SseEvent::Closed(error));
                        return;
                    }
                };
                for (event, data) in events {
                    let sent = match event.as_str() {
                        "endpoint" => tx.send(SseEvent::Endpoint(data)),
                        "message" => match read_messages(&data) {
                            Ok(messages) => tx.send(SseEvent::Messages(messages)),
                            Err(error) => {
                                let _ = tx.send(SseEvent::Closed(error));
                                return;
                            }
                        },
                        _ => Ok(()),
                    };
                    if sent.is_err() {
                        return;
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

/// A legacy HTTP+SSE session: where its messages are sent, and its open event stream.
struct SseSession {
    endpoint: url::Url,
    reader: SseReader,
}

/// `idKey`: the key a JSON-RPC id is filed under (a number and its text are the same id).
fn id_key(id: Option<&JsJson>) -> String {
    match id {
        Some(id @ (JsJson::Number(_) | JsJson::String(_))) => js_json::js_string(id),
        _ => String::new(),
    }
}

/// Node's `readMessages`: the JSON-RPC messages `text` holds.
fn read_messages(text: &str) -> Result<Vec<JsJson>, McpError> {
    let parsed = js_json::parse(text, MAX_ANSWER_DEPTH).ok_or_else(|| {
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

/// A message is a request or a notification of the server's own.
fn is_server_request(message: &JsJson) -> bool {
    matches!(field(message, "method"), Some(JsJson::String(_)))
}

/// Why a request failed.
enum Failure {
    /// The server ended the session: a new one is started and the request sent again.
    SessionEnded,
    Mcp(McpError),
}

impl From<McpError> for Failure {
    fn from(error: McpError) -> Self {
        Self::Mcp(error)
    }
}

/// A request of OneUptime's own: `{jsonrpc, id, method, params}`.
fn request_message(id: u64, method: &str, params: &JsJson) -> JsJson {
    JsJson::Object(vec![
        ("jsonrpc".to_string(), JsJson::String("2.0".to_string())),
        ("id".to_string(), JsJson::Number(id as f64)),
        ("method".to_string(), JsJson::String(method.to_string())),
        ("params".to_string(), params.clone()),
    ])
}

/// The `notifications/initialized` notification.
fn initialized_notification() -> JsJson {
    JsJson::Object(vec![
        ("jsonrpc".to_string(), JsJson::String("2.0".to_string())),
        (
            "method".to_string(),
            JsJson::String("notifications/initialized".to_string()),
        ),
    ])
}

/// `buildHeaders` as Node sends them: the sign-in's headers, the User-Agent, then the
/// request's own - one header of a name replacing the last in place, as an object spread
/// does - and of headers whose names differ only in case, the last, as Node's `http` keeps
/// them.
pub(crate) fn merge_headers(
    sign_in: Vec<(String, String)>,
    user_agent: &str,
    own: Vec<(String, String)>,
) -> Vec<(String, String)> {
    let mut object: Vec<(String, String)> = Vec::new();
    for (name, value) in sign_in
        .into_iter()
        .chain([("User-Agent".to_string(), user_agent.to_string())])
        .chain(own)
    {
        match object.iter_mut().find(|(known, _)| *known == name) {
            Some(entry) => entry.1 = value,
            None => object.push((name, value)),
        }
    }
    let mut sent: Vec<(String, String)> = Vec::new();
    for (name, value) in object {
        match sent
            .iter_mut()
            .find(|(known, _)| known.eq_ignore_ascii_case(&name))
        {
            Some(entry) => *entry = (name, value),
            None => sent.push((name, value)),
        }
    }
    sent
}

/// Node's `McpClient` of one server, reached directly.
pub(crate) struct DirectClient<'a> {
    url: String,
    egress: &'a McpEgress,
    sign_in: &'a SignIn,
    user_agent: String,
    client_info: ClientInfo,
    connect_timeout: Duration,
    list_timeout: Duration,
    max_bytes: usize,
    next_id: u64,
    session_id: Option<String>,
    handshake: Option<McpServerHandshake>,
    sse_session: Option<SseSession>,
    /// Whether the sign-in is asking its token URL for a token, which a request's deadline
    /// lets run to its own end.
    signing_in: Arc<AtomicBool>,
    is_closed: bool,
}

/// What a [`DirectClient`] is made with.
pub(crate) struct ClientSettings<'a> {
    pub(crate) url: String,
    pub(crate) egress: &'a McpEgress,
    pub(crate) sign_in: &'a SignIn,
    pub(crate) user_agent: String,
    pub(crate) client_info: ClientInfo,
    pub(crate) connect_timeout: Duration,
    pub(crate) list_timeout: Duration,
    pub(crate) max_bytes: usize,
}

impl<'a> DirectClient<'a> {
    pub(crate) fn new(settings: ClientSettings<'a>) -> Self {
        let ClientSettings {
            url,
            egress,
            sign_in,
            user_agent,
            client_info,
            connect_timeout,
            list_timeout,
            max_bytes,
        } = settings;
        Self {
            url,
            egress,
            sign_in,
            user_agent,
            client_info,
            connect_timeout,
            list_timeout,
            max_bytes,
            next_id: 1,
            session_id: None,
            handshake: None,
            sse_session: None,
            signing_in: Arc::default(),
            is_closed: false,
        }
    }

    fn take_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// `redact`: `text` with each secret of at least four characters replaced, cut to
    /// `max_chars`.
    pub(crate) fn redact(&self, text: &str, max_chars: usize) -> String {
        redact_with(text, &self.sign_in.secret_values(), max_chars)
    }

    /// `describeFailure` of a failure the client reports: its message redacted.
    fn described(&self, mut error: McpError) -> McpError {
        error.message = self.redact(&error.message, 1000);
        error
    }

    fn closed() -> McpError {
        McpError::new(
            FailureKind::Other,
            "The connection to the MCP server was closed.",
        )
    }

    /// `buildHeaders`.
    async fn headers(&self, own: Vec<(&str, String)>) -> Result<Vec<(String, String)>, McpError> {
        let sign_in = {
            let _asking = SigningIn::start(&self.signing_in, self.sign_in.asks_for_token());
            self.sign_in.headers(self.egress).await?
        };
        Ok(merge_headers(
            sign_in,
            &self.user_agent,
            own.into_iter()
                .map(|(name, value)| (name.to_string(), value))
                .collect(),
        ))
    }

    /// The session's headers (`getSessionHeaders`).
    fn session_headers(&self, protocol_version: &str) -> Vec<(&'static str, String)> {
        let mut headers = vec![("MCP-Protocol-Version", protocol_version.to_string())];
        if let Some(session) = &self.session_id {
            headers.push(("Mcp-Session-Id", session.clone()));
        }
        headers
    }

    /// A POST of `body` to the server, its answer read up to `max_bytes`.
    async fn post(
        &self,
        own: Vec<(&'static str, String)>,
        body: &JsJson,
        max_bytes: usize,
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
                &self.url,
                &headers,
                Some(js_json::json_stringify(body)),
                max_bytes,
            )
            .await
    }

    /// Node's `connect`: the session's handshake, a session started for it when there is none.
    pub(crate) async fn connect(&mut self) -> Result<McpServerHandshake, McpError> {
        if self.is_closed {
            return Err(Self::closed());
        }
        if let Some(handshake) = &self.handshake {
            return Ok(handshake.clone());
        }
        self.session_id = None;
        self.close_sse_session();
        let deadline = tokio::time::Instant::now() + self.connect_timeout;
        let signing_in = Arc::clone(&self.signing_in);
        let started = until(deadline, &signing_in, self.start_session()).await;
        let handshake = match started {
            Some(Ok(handshake)) => handshake,
            Some(Err(error)) => {
                self.close_sse_session();
                return Err(self.described(error));
            }
            None => {
                self.close_sse_session();
                return Err(timed_out());
            }
        };
        self.handshake = Some(handshake.clone());
        Ok(handshake)
    }

    /// Node's `startSession`: a Streamable HTTP session, or a legacy one when the server
    /// refuses the InitializeRequest with a 4xx other than 401 or 403.
    async fn start_session(&mut self) -> Result<McpServerHandshake, McpError> {
        let id = self.take_id();
        let body = request_message(id, "initialize", &self.initialize_params());
        let mut answer = self.post(Vec::new(), &body, self.max_bytes).await?;
        match answer.status {
            401 | 403 => return Err(self.sign_in_refusal(answer).await),
            400..=499 => {
                let status = answer.status;
                drop(answer);
                return self.start_sse_session(status).await;
            }
            200..=299 => {}
            _ => return Err(self.http_failure(answer).await),
        }
        let session_id = read_text(Some(&JsJson::String(answer.header("mcp-session-id"))));
        let message = self.read_answer(&mut answer, id, true).await?;
        let handshake = read_handshake(self.read_result(&message)?, McpTransport::StreamableHttp)?;
        self.session_id = session_id;
        let own = self.session_headers(&handshake.protocol_version);
        let answer = self
            .post(own, &initialized_notification(), self.max_bytes)
            .await?;
        match answer.status {
            401 | 403 => Err(self.sign_in_refusal(answer).await),
            200..=299 => Ok(handshake),
            _ => Err(self.http_failure(answer).await),
        }
    }

    /// `buildInitializeParams`.
    fn initialize_params(&self) -> JsJson {
        JsJson::Object(vec![
            (
                "protocolVersion".to_string(),
                JsJson::String(CLIENT_PROTOCOL_VERSION.to_string()),
            ),
            ("capabilities".to_string(), JsJson::Object(Vec::new())),
            ("clientInfo".to_string(), self.client_info.to_json()),
        ])
    }

    /// Node's `startSseSession`: a GET of the event stream, its `endpoint` event (on the
    /// server's own host), and the InitializeRequest and its notification sent over it.
    async fn start_sse_session(
        &mut self,
        post_status: u16,
    ) -> Result<McpServerHandshake, McpError> {
        self.close_sse_session();
        let headers = self
            .headers(vec![("Accept", "text/event-stream".to_string())])
            .await?;
        let answer = self
            .egress
            .send(
                reqwest::Method::GET,
                &self.url,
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
        let endpoint = loop {
            match reader.rx.recv().await {
                Some(SseEvent::Endpoint(data)) => break data,
                Some(SseEvent::Messages(_)) => continue,
                Some(SseEvent::Closed(error)) => return Err(error),
                None => {
                    return Err(McpError::new(
                        FailureKind::Unreachable,
                        "The server closed its event stream.",
                    ))
                }
            }
        };
        let endpoint = self.resolve_sse_endpoint(&endpoint)?;
        self.sse_session = Some(SseSession { endpoint, reader });
        let started: Result<McpServerHandshake, McpError> = async {
            let id = self.take_id();
            let message = self
                .request_over_sse(id, "initialize", &self.initialize_params())
                .await?;
            let handshake = read_handshake(self.read_result(&message)?, McpTransport::Sse)?;
            self.post_sse_message(&initialized_notification(), self.max_bytes)
                .await?;
            Ok(handshake)
        }
        .await;
        if started.is_err() {
            self.close_sse_session();
        }
        started
    }

    /// Node's `resolveSseEndpoint`: the stream's address for messages, which must be on the
    /// server's own scheme, host and port, so its sign-in goes nowhere else.
    fn resolve_sse_endpoint(&self, data: &str) -> Result<url::Url, McpError> {
        let not_a_url = || {
            McpError::new(
                FailureKind::NotAnMcpServer,
                "The server's event stream gave an address for its messages that is not a URL.",
            )
        };
        let base = url::Url::parse(&self.url).map_err(|_| not_a_url())?;
        let endpoint = base.join(js_trim(data)).map_err(|_| not_a_url())?;
        if !endpoint.origin().is_tuple() || endpoint.origin() != base.origin() {
            return Err(McpError::new(
                FailureKind::NotAnMcpServer,
                "The server asked OneUptime to send its messages to another host. OneUptime only sends them to the host of the URL you gave.",
            ));
        }
        Ok(endpoint)
    }

    fn close_sse_session(&mut self) {
        self.sse_session = None;
    }

    /// Node's `postSseMessage`.
    async fn post_sse_message(&self, body: &JsJson, max_bytes: usize) -> Result<(), McpError> {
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
                endpoint.as_str(),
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

    /// Node's `requestOverSse`: a request posted, its answer read from the event stream, the
    /// server's own requests answered meanwhile.
    async fn request_over_sse(
        &mut self,
        id: u64,
        method: &str,
        params: &JsJson,
    ) -> Result<JsJson, McpError> {
        self.post_sse_message(&request_message(id, method, params), self.max_bytes)
            .await?;
        let expected = id.to_string();
        loop {
            let next = match self.sse_session.as_mut() {
                Some(session) => session.reader.rx.recv().await,
                None => None,
            };
            match next {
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
                Some(SseEvent::Closed(error)) => {
                    self.close_sse_session();
                    self.handshake = None;
                    return Err(error);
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

    /// A reply to the server's own request over the legacy session.
    async fn reply_sse(&self, message: &JsJson) {
        let Some(reply) = build_reply_message(message) else {
            return;
        };
        let _ = tokio::time::timeout(
            CLOSE_TIMEOUT,
            self.post_sse_message(&reply, MAX_SMALL_ANSWER_BYTES),
        )
        .await;
    }

    /// Node's `request`: `method` with `params` on the session, started again once if the
    /// server ended it.
    async fn request(
        &mut self,
        method: &str,
        params: JsJson,
        timeout: Duration,
    ) -> Result<JsJson, McpError> {
        self.connect().await?;
        match self.request_once(method, &params, timeout).await {
            Err(Failure::SessionEnded) => {}
            Err(Failure::Mcp(error)) => return Err(error),
            Ok(result) => return Ok(result),
        }
        self.handshake = None;
        self.session_id = None;
        self.connect().await?;
        match self.request_once(method, &params, timeout).await {
            Ok(result) => Ok(result),
            Err(Failure::Mcp(error)) => Err(error),
            Err(Failure::SessionEnded) => {
                self.handshake = None;
                self.session_id = None;
                Err(McpError::new(
                    FailureKind::ServerError,
                    "The server ended the session again as soon as it was started (HTTP 404).",
                )
                .with_status(404))
            }
        }
    }

    /// Node's `requestOnce`, within `timeout`.
    async fn request_once(
        &mut self,
        method: &str,
        params: &JsJson,
        timeout: Duration,
    ) -> Result<JsJson, Failure> {
        let id = self.take_id();
        let deadline = tokio::time::Instant::now() + timeout;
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
            Some(McpTransport::Sse)
        ) {
            let message = self.request_over_sse(id, method, params).await?;
            return Ok(self.read_result(&message)?.unwrap_or(JsJson::Null));
        }
        let protocol_version = self
            .handshake
            .as_ref()
            .map(|handshake| handshake.protocol_version.clone())
            .unwrap_or_default();
        let own = self.session_headers(&protocol_version);
        let mut answer = self
            .post(own, &request_message(id, method, params), self.max_bytes)
            .await?;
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
        &self,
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

    /// Node's `replyStreamable`: the server's own request answered - `ping` with an empty
    /// result, anything else as a method not found - its fate not awaited longer than closing
    /// a session is.
    async fn reply(&self, message: &JsJson) {
        let Some(reply) = build_reply_message(message) else {
            return;
        };
        let own = match self.handshake.as_ref() {
            Some(handshake) => self.session_headers(&handshake.protocol_version),
            None => Vec::new(),
        };
        let _ = tokio::time::timeout(
            CLOSE_TIMEOUT,
            self.post(own, &reply, MAX_SMALL_ANSWER_BYTES),
        )
        .await;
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

    /// Node's `readErrorExcerpt`: what an error answer says, its JSON-RPC error's message when
    /// it has one.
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
        let parsed = js_json::parse(trimmed, MAX_ANSWER_DEPTH);
        let message = parsed
            .as_ref()
            .and_then(|parsed| field(parsed, "error"))
            .filter(|error| matches!(error, JsJson::Object(_)))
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

    /// Node's `listTools`: the server's tools, page by page.
    pub(crate) async fn list_tools(&mut self) -> Result<McpToolList, McpError> {
        let handshake = self.connect().await?;
        if !handshake.offers_tools {
            return Ok(McpToolList {
                is_complete: true,
                ..McpToolList::default()
            });
        }
        match self.read_tool_pages().await {
            Err(error) if error.rpc_code == Some(JSON_RPC_METHOD_NOT_FOUND) => Ok(McpToolList {
                is_complete: true,
                ..McpToolList::default()
            }),
            outcome => outcome,
        }
    }

    /// Node's `readToolPages`.
    async fn read_tool_pages(&mut self) -> Result<McpToolList, McpError> {
        let mut list = McpToolList::default();
        let mut names: Vec<String> = Vec::new();
        let mut cursor: Option<String> = None;
        let mut pages = 0;
        loop {
            let params = cursor
                .as_ref()
                .map(|cursor| vec![("cursor".to_string(), JsJson::String(cursor.clone()))])
                .unwrap_or_default();
            let result = self
                .request("tools/list", JsJson::Object(params), self.list_timeout)
                .await?;
            pages += 1;
            if let Some(JsJson::Array(tools)) = field(&result, "tools") {
                for tool in tools.iter().filter_map(read_mcp_tool_description) {
                    if names.contains(&tool.name) {
                        continue;
                    }
                    names.push(tool.name.clone());
                    if list.tools.len() >= MAX_EXTERNAL_MCP_SERVER_TOOLS {
                        list.left_out += 1;
                        continue;
                    }
                    list.tools.push(tool);
                }
            }
            cursor = read_text(field(&result, "nextCursor"));
            if cursor.is_some() && list.tools.len() >= MAX_EXTERNAL_MCP_SERVER_TOOLS {
                break;
            }
            if cursor.is_none() || pages >= MAX_EXTERNAL_MCP_SERVER_TOOL_PAGES {
                break;
            }
        }
        list.is_complete = cursor.is_none();
        Ok(list)
    }

    /// Node's `callTool`: one tool called, and what the server answered.
    pub(crate) async fn call_tool(
        &mut self,
        name: &str,
        arguments: JsJson,
        timeout: Duration,
    ) -> Result<JsJson, McpError> {
        let params = JsJson::Object(vec![
            ("name".to_string(), JsJson::String(name.to_string())),
            ("arguments".to_string(), arguments),
        ]);
        self.request("tools/call", params, timeout).await
    }

    /// Node's `close`: the event stream closed, and a Streamable HTTP session ended with a
    /// DELETE whose answer is not waited for longer than [`CLOSE_TIMEOUT`].
    pub(crate) async fn close(&mut self) {
        if self.is_closed {
            return;
        }
        self.is_closed = true;
        let handshake = self.handshake.take();
        self.close_sse_session();
        let session = self.session_id.take();
        let (Some(handshake), Some(session)) = (handshake, session) else {
            return;
        };
        if handshake.transport != McpTransport::StreamableHttp {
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
                    &self.url,
                    &headers,
                    None,
                    MAX_SMALL_ANSWER_BYTES,
                )
                .await
        };
        let _ = tokio::time::timeout(CLOSE_TIMEOUT, ending).await;
    }
}

/// Node's `buildReply` of the server's own request: `ping` gets an empty result, anything else
/// a method not found; a notification gets nothing.
fn build_reply_message(message: &JsJson) -> Option<JsJson> {
    let id = field(message, "id").filter(|id| **id != JsJson::Null)?;
    let outcome = match field(message, "method") {
        Some(JsJson::String(method)) if method == "ping" => {
            ("result".to_string(), JsJson::Object(Vec::new()))
        }
        _ => (
            "error".to_string(),
            JsJson::Object(vec![
                (
                    "code".to_string(),
                    JsJson::Number(JSON_RPC_METHOD_NOT_FOUND),
                ),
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

/// A token request under way, until dropped.
struct SigningIn<'a>(&'a AtomicBool, bool);

impl<'a> SigningIn<'a> {
    fn start(flag: &'a AtomicBool, asks: bool) -> Self {
        if asks {
            flag.store(true, Ordering::SeqCst);
        }
        Self(flag, asks)
    }
}

impl Drop for SigningIn<'_> {
    fn drop(&mut self) {
        if self.1 {
            self.0.store(false, Ordering::SeqCst);
        }
    }
}

/// What `work` comes to by `deadline`, or `None`, as Node's session and request timers abort a
/// request: they abort the request's own signal, not the sign-in's token request
/// (`signing_in`), which has a timeout of its own. So past the deadline, a token request under
/// way runs to its own end, and its failure is the one described.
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

/// A request the server did not answer in time.
fn timed_out() -> McpError {
    McpError::new(FailureKind::TimedOut, "The server did not answer in time.")
}

/// Node's `readHandshake`: what the server's InitializeResult says.
fn read_handshake(
    result: Option<JsJson>,
    transport: McpTransport,
) -> Result<McpServerHandshake, McpError> {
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
    Ok(McpServerHandshake {
        transport,
        proxy_transport_mode: None,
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

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn headers_are_sent_as_nodes_http_sends_the_object_it_is_given() {
        // The request's own headers come last, and replace one of the same name in place.
        assert_eq!(
            merge_headers(
                pairs(&[("Authorization", "Bearer a"), ("X-Key", "k")]),
                "OneUptime/1.0 (+https://oneuptime.com)",
                pairs(&[("Accept", "text/event-stream")]),
            ),
            pairs(&[
                ("Authorization", "Bearer a"),
                ("X-Key", "k"),
                ("User-Agent", "OneUptime/1.0 (+https://oneuptime.com)"),
                ("Accept", "text/event-stream"),
            ])
        );
        // Of names that differ only in case, the last set is the one sent.
        assert_eq!(
            merge_headers(pairs(&[("user-agent", "theirs")]), "ours", Vec::new()),
            pairs(&[("User-Agent", "ours")])
        );
    }

    #[test]
    fn a_handshake_is_read_as_node_reads_it() {
        let result = js_json::parse(
            r#"{"protocolVersion":"2025-06-18","serverInfo":{"name":" files ","version":"1.2"},"capabilities":{"resources":{}}}"#,
            8,
        );
        let handshake = read_handshake(result, McpTransport::StreamableHttp);
        assert_eq!(
            handshake
                .as_ref()
                .map(|h| (h.server_name.clone(), h.offers_tools)),
            Ok((Some("files".to_string()), false))
        );
        let refused = read_handshake(js_json::parse("{}", 8), McpTransport::Sse);
        assert_eq!(
            refused.map_err(|error| error.kind),
            Err(FailureKind::NotAnMcpServer)
        );
    }
}

#[cfg(test)]
#[path = "client_tests.rs"]
mod client_tests;
