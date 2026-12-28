//! Unified MCP HTTP + SSE protocol client (Node's `McpClient`), shared between the server
//! (`ou-ai`) and the Runner (`ou-runbook`).

use std::fmt;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use async_trait::async_trait;
use serde::{Serialize, Serializer};

use super::egress::{Answer, McpEgress};
use super::error::{FailureKind, McpError, JSON_RPC_METHOD_NOT_FOUND};
use super::sse::{SseEvent, SseParser, SseReader, SseSession};
use super::{
    field, read_messages, read_text, timed_out, ACCEPT, CLIENT_PROTOCOL_VERSION, CLIENT_REDACTED,
    CLOSE_TIMEOUT, MAX_ANSWER_DEPTH, MAX_ERROR_EXCERPT_CHARS, MAX_SMALL_ANSWER_BYTES,
    MAX_SSE_STREAM_BYTES,
};
use crate::js_json::{self, js_slice, utf16_len, JsJson};
use crate::kubectl_policy::js_trim;

/// How an HTTP MCP session reaches the server (`ExternalMcpServerTransport`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpTransport {
    /// Streamable HTTP.
    StreamableHttp,
    /// Legacy HTTP+SSE (protocol 2024-11-05).
    Sse,
}

impl McpTransport {
    /// The transport's name, as persisted and reported in envelopes.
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

impl Serialize for McpTransport {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// Who OneUptime says it is to the MCP server (`McpClientInfo`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpClientInfo {
    /// Client name (e.g. `oneuptime-ai`).
    pub name: String,
    /// Client version.
    pub version: String,
    /// Optional client display title.
    pub title: Option<String>,
}

impl McpClientInfo {
    /// The `clientInfo` of an `initialize` request.
    pub fn to_json(&self) -> JsJson {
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

/// What the MCP server returned from `initialize` (`McpServerHandshake`).
#[derive(Debug, Clone, PartialEq)]
pub struct McpHandshake {
    /// Which HTTP transport the session negotiated.
    pub transport: McpTransport,
    /// The MCP protocol revision the server speaks.
    pub protocol_version: String,
    /// Whether the server advertised tools capability.
    pub offers_tools: bool,
    /// Server name.
    pub server_name: Option<String>,
    /// Server title.
    pub server_title: Option<String>,
    /// Server version.
    pub server_version: Option<String>,
    /// Server instructions.
    pub instructions: Option<String>,
}

impl McpHandshake {
    /// Node's `handshakeToJson`.
    pub fn to_json(&self) -> JsJson {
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

/// Authentication provider supplying request headers and secret values to redact for
/// [`McpHttpClient`].
#[async_trait]
pub trait McpSignIn: Send + Sync {
    /// Whether acquiring headers contacts an OAuth token endpoint (which keeps its own timeout).
    fn asks_for_token(&self) -> bool;

    /// Returns headers added for authentication before `User-Agent` and request-specific headers.
    async fn headers(&self, egress: &McpEgress) -> Result<Vec<(String, String)>, McpError>;

    /// Returns secret values that must be redacted from client-reported error messages.
    fn secret_values(&self) -> Vec<String>;
}

/// `McpClient.redact`: each secret of at least four UTF-16 characters replaced in order, then cut
/// to `max_chars`.
pub fn redact_with(text: &str, secrets: &[String], max_chars: usize) -> String {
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

/// `buildHeaders` as Node sends them: the sign-in's headers, the `User-Agent`, then the
/// request's own — one header of a name replacing the last in place, and of headers whose names
/// differ only in ASCII case, the last one wins.
pub fn merge_headers(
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

/// Node's `readHandshake`: parses an `initialize` result into an [`McpHandshake`].
pub fn read_handshake(
    result: Option<JsJson>,
    transport: McpTransport,
) -> Result<McpHandshake, McpError> {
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
    Ok(McpHandshake {
        transport,
        protocol_version: js_slice(protocol_version, 40).to_string(),
        offers_tools,
        server_name: text(field(&server_info, "name"), 200),
        server_title: text(field(&server_info, "title"), 200),
        server_version: text(field(&server_info, "version"), 60),
        instructions: text(field(&result, "instructions"), 4000),
    })
}

/// Settings used to construct [`McpHttpClient`].
pub struct McpHttpClientSettings<'a> {
    /// Target MCP endpoint URL.
    pub url: String,
    /// Guarded egress transport.
    pub egress: McpEgress,
    /// Authentication provider.
    pub sign_in: &'a dyn McpSignIn,
    /// `User-Agent` header value.
    pub user_agent: String,
    /// `initialize` JSON-RPC `params` payload.
    pub initialize_params: JsJson,
    /// Timeout for establishing/re-establishing a session.
    pub connect_timeout: Duration,
    /// Maximum response size in bytes.
    pub max_bytes: usize,
}

impl fmt::Debug for McpHttpClientSettings<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpHttpClientSettings")
            .field("url", &self.url)
            .field("egress", &self.egress)
            .field("user_agent", &self.user_agent)
            .field("connect_timeout", &self.connect_timeout)
            .field("max_bytes", &self.max_bytes)
            .finish_non_exhaustive()
    }
}

/// Shared MCP HTTP+SSE protocol client (Node's `McpClient`).
pub struct McpHttpClient<'a> {
    url: String,
    egress: McpEgress,
    sign_in: &'a dyn McpSignIn,
    user_agent: String,
    initialize_params: JsJson,
    connect_timeout: Duration,
    max_bytes: usize,
    next_id: u64,
    session_id: Option<String>,
    handshake: Option<McpHandshake>,
    sse_session: Option<SseSession>,
    /// Whether sign-in is currently contacting an OAuth token URL (which keeps its own deadline).
    signing_in: Arc<AtomicBool>,
    is_closed: bool,
}

impl fmt::Debug for McpHttpClient<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpHttpClient")
            .field("url", &self.url)
            .field("egress", &self.egress)
            .field("user_agent", &self.user_agent)
            .field("connect_timeout", &self.connect_timeout)
            .field("max_bytes", &self.max_bytes)
            .field("next_id", &self.next_id)
            .field("has_session_id", &self.session_id.is_some())
            .field("handshake", &self.handshake)
            .field("has_sse_session", &self.sse_session.is_some())
            .field("is_closed", &self.is_closed)
            .finish_non_exhaustive()
    }
}

impl<'a> McpHttpClient<'a> {
    /// Builds a new unconnected MCP HTTP client.
    pub fn new(settings: McpHttpClientSettings<'a>) -> Self {
        let McpHttpClientSettings {
            url,
            egress,
            sign_in,
            user_agent,
            initialize_params,
            connect_timeout,
            max_bytes,
        } = settings;
        Self {
            url,
            egress,
            sign_in,
            user_agent,
            initialize_params,
            connect_timeout,
            max_bytes,
            next_id: 1,
            session_id: None,
            handshake: None,
            sse_session: None,
            signing_in: Arc::default(),
            is_closed: false,
        }
    }

    /// Returns the active handshake, if connected.
    pub fn handshake(&self) -> Option<&McpHandshake> {
        self.handshake.as_ref()
    }

    fn take_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// Redacts all secrets from `text` and truncates to `max_chars`.
    fn redact(&self, text: &str, max_chars: usize) -> String {
        redact_with(text, &self.sign_in.secret_values(), max_chars)
    }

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

    /// `buildHeaders`: merges sign-in headers, `User-Agent`, and request headers case-insensitively.
    pub(crate) async fn headers(
        &self,
        own: Vec<(&str, String)>,
    ) -> Result<Vec<(String, String)>, McpError> {
        let sign_in = {
            let _asking = SigningIn::start(&self.signing_in, self.sign_in.asks_for_token());
            self.sign_in.headers(&self.egress).await?
        };
        Ok(merge_headers(
            sign_in,
            &self.user_agent,
            own.into_iter()
                .map(|(name, value)| (name.to_string(), value))
                .collect(),
        ))
    }

    fn session_headers(&self, protocol_version: &str) -> Vec<(&'static str, String)> {
        let mut headers = vec![("MCP-Protocol-Version", protocol_version.to_string())];
        if let Some(session) = &self.session_id {
            headers.push(("Mcp-Session-Id", session.clone()));
        }
        headers
    }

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

    /// Node's `connect`: returns the active session's handshake, starting a Streamable HTTP
    /// session (with automatic fallback to legacy HTTP+SSE on 4xx) when not yet connected.
    pub async fn connect(&mut self) -> Result<McpHandshake, McpError> {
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

    async fn start_session(&mut self) -> Result<McpHandshake, McpError> {
        let id = self.take_id();
        let body = request_message(id, "initialize", &self.initialize_params);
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

    async fn start_sse_session(&mut self, post_status: u16) -> Result<McpHandshake, McpError> {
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
        let init_params = self.initialize_params.clone();
        let started: Result<McpHandshake, McpError> = async {
            let id = self.take_id();
            let message = self
                .request_over_sse(id, "initialize", &init_params)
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

    /// Node's `request`: sends `method` with `params` on the active session, reconnecting once
    /// if the server ended the Streamable HTTP session with HTTP 404.
    pub async fn request(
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

    /// Node's `close`: closes any open SSE stream and ends a Streamable HTTP session with a
    /// DELETE whose answer is not waited for longer than [`CLOSE_TIMEOUT`].
    pub async fn close(&mut self) {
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

/// Builds the JSON-RPC `initialize` `params` payload for `client_info`.
pub fn build_initialize_params(client_info: &McpClientInfo) -> JsJson {
    JsJson::Object(vec![
        (
            "protocolVersion".to_string(),
            JsJson::String(CLIENT_PROTOCOL_VERSION.to_string()),
        ),
        ("capabilities".to_string(), JsJson::Object(Vec::new())),
        ("clientInfo".to_string(), client_info.to_json()),
    ])
}

fn id_key(id: Option<&JsJson>) -> String {
    match id {
        Some(id @ (JsJson::Number(_) | JsJson::String(_))) => js_json::js_string(id),
        _ => String::new(),
    }
}

fn is_server_request(message: &JsJson) -> bool {
    matches!(field(message, "method"), Some(JsJson::String(_)))
}

enum Failure {
    SessionEnded,
    Mcp(McpError),
}

impl From<McpError> for Failure {
    fn from(error: McpError) -> Self {
        Self::Mcp(error)
    }
}

fn request_message(id: u64, method: &str, params: &JsJson) -> JsJson {
    JsJson::Object(vec![
        ("jsonrpc".to_string(), JsJson::String("2.0".to_string())),
        ("id".to_string(), JsJson::Number(id as f64)),
        ("method".to_string(), JsJson::String(method.to_string())),
        ("params".to_string(), params.clone()),
    ])
}

fn initialized_notification() -> JsJson {
    JsJson::Object(vec![
        ("jsonrpc".to_string(), JsJson::String("2.0".to_string())),
        (
            "method".to_string(),
            JsJson::String("notifications/initialized".to_string()),
        ),
    ])
}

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

#[cfg(test)]
mod tests {
    use super::*;

    struct NoopSignIn;

    #[async_trait]
    impl McpSignIn for NoopSignIn {
        fn asks_for_token(&self) -> bool {
            false
        }

        async fn headers(&self, _egress: &McpEgress) -> Result<Vec<(String, String)>, McpError> {
            Ok(Vec::new())
        }

        fn secret_values(&self) -> Vec<String> {
            Vec::new()
        }
    }

    #[test]
    fn shared_client_helpers_handle_invalid_messages_flags_and_sse_endpoints() {
        assert_eq!(
            read_handshake(None, McpTransport::StreamableHttp)
                .err()
                .map(|e| e.kind),
            Some(FailureKind::NotAnMcpServer)
        );
        assert!(read_messages("{").is_err());
        assert!(build_reply_message(&JsJson::Object(Vec::new())).is_none());
        let flag = Arc::new(AtomicBool::new(false));
        {
            let _guard = SigningIn::start(&flag, true);
            assert!(flag.load(Ordering::SeqCst));
        }
        assert!(!flag.load(Ordering::SeqCst));

        let sign_in = NoopSignIn;
        let client = McpHttpClient::new(McpHttpClientSettings {
            url: "not a url".to_string(),
            egress: McpEgress::default(),
            sign_in: &sign_in,
            user_agent: "Test/1.0".to_string(),
            initialize_params: JsJson::Object(Vec::new()),
            connect_timeout: Duration::from_secs(1),
            max_bytes: 1024,
        });
        assert!(client.resolve_sse_endpoint("/msg").is_err());
    }
}
