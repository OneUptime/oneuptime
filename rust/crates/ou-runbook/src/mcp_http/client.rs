//! HTTP and SSE session client for MCP proxy connections.

use super::oauth::SignIn;
use super::*;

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
            headers.retain(|(name, _)| !name.eq_ignore_ascii_case("Authorization"));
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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::post;
    use axum::Router;
    use std::collections::BTreeMap;
    use std::path::Path;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn oauth_bearer_header_replaces_authorization_headers_case_insensitively(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let app = Router::new().route(
            "/token",
            post(|| async { r#"{"access_token":"oauth-token-direct-123","expires_in":300}"# }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let base_env = BTreeMap::new();
        let allowlist: Vec<AllowlistEntry> = ["127.0.0.1"]
            .into_iter()
            .filter_map(AllowlistEntry::parse)
            .collect();
        let trust_roots = TrustRoots::of_process();
        let context = ProxyContext {
            base_env: &base_env,
            own_credentials: &[],
            stdio_allowlist: &[],
            temp_dir: Path::new("/tmp"),
            egress_allowlist: &allowlist,
            trust_roots: &trust_roots,
        };
        let target_url = url::Url::parse(&format!("http://127.0.0.1:{port}/mcp"))?;
        let token_url = url::Url::parse(&format!("http://127.0.0.1:{port}/token"))?;
        let target = HttpTarget {
            url: target_url.clone(),
            allow_private_network: true,
        };
        let oauth = OAuthClient {
            token_url,
            client_id: "cid".to_string(),
            client_secret: "csecret".to_string(),
            scope: None,
            audience: None,
        };
        let mut secrets = Vec::new();
        let mut client = Client {
            url: &target_url,
            egress: Egress::new(&target, &context),
            headers: vec![
                ("authorization".to_string(), "Bearer old-lower".to_string()),
                ("AuThOrIzAtIoN".to_string(), "Bearer old-mixed".to_string()),
                ("AUTHORIZATION".to_string(), "Bearer old-upper".to_string()),
                ("X-Trace-Id".to_string(), "trace-42".to_string()),
            ],
            sign_in: Some(SignIn {
                oauth: &oauth,
                cache_key: format!("client-headers-test-{}", uuid::Uuid::new_v4()),
            }),
            user_agent: "Test-UA/1.0".to_string(),
            secrets: &mut secrets,
            max_bytes: 64 * 1024,
            timeout: Duration::from_secs(5),
            next_id: 1,
            session_id: None,
            handshake: None,
            sse_session: None,
            signing_in: Arc::default(),
        };

        let built = client
            .headers(vec![("Accept", "application/json".to_string())])
            .await
            .map_err(|err| err.message)?;
        drop(client);
        server.abort();

        let auth_headers: Vec<&(String, String)> = built
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("authorization"))
            .collect();
        assert_eq!(
            auth_headers,
            vec![&(
                "Authorization".to_string(),
                "Bearer oauth-token-direct-123".to_string()
            )]
        );
        assert!(built
            .iter()
            .any(|(name, value)| name == "X-Trace-Id" && value == "trace-42"));
        assert!(built
            .iter()
            .any(|(name, value)| name == "User-Agent" && value == "Test-UA/1.0"));
        assert!(built
            .iter()
            .any(|(name, value)| name == "Accept" && value == "application/json"));
        assert!(secrets.iter().any(|s| s == "oauth-token-direct-123"));
        Ok(())
    }
}
