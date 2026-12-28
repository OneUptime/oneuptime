//! Test connection to a project's own MCP server, against a fake MCP server on this machine
//! (Node's `ExternalMcpServerCheck`, `McpClient`, `McpSignIn` and `GuardedMcpHttpTransport`):
//! Streamable HTTP with JSON and event-stream answers, the legacy HTTP+SSE transport, a
//! session the server ends, sign-ins it refuses, OAuth client credentials, and the addresses
//! OneUptime never reaches. Node's words come from its code; the fingerprints from running
//! Node's hash on the same tools.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::extract::Request;
use axum::response::Response;
use axum::Router;
use base64::Engine as _;
use ou_ai::external_mcp::check::{
    run_connection_check, ExternalMcpServerConnectionCheck, ExternalMcpSettings,
};
use ou_ai::external_mcp::error::FailureKind;
use ou_ai::external_mcp::store::{
    ExternalMcpServerStore, McpProxyJob, McpProxyRunner, RunnerJobState, StoredMcpServer,
};
use ou_ai::StaticDnsLookup;
use ou_db_pg::{DbError, InteractionProps};
use ou_http_kit::AllowlistEntry;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::common::{TestResult, PROJECT};

/// The bearer token the fake server takes.
pub(crate) const TOKEN: &str = "tok-ops-7f3a9c";

/// What Node's hash gives the fake server's tools (`getMcpToolFingerprint`, run in Node).
const GET_POD_LOGS_FINGERPRINT: &str =
    "461a0195a26f1c36f65cd61a66363bdbcff88dcdc11fec5a42c8224e22f38783";
const RESTART_DEPLOYMENT_FINGERPRINT: &str =
    "82a6caa9fb01f8211bca761783053fb3c8288edac19bd35c67f69940af485a13";
const LIST_NAMESPACES_FINGERPRINT: &str =
    "09c9d91c30a0ab77eb62117c3149b00533bb23eafed460bd96591a9b30ec2096";

/// The OAuth client the fake token URL knows, and the token it hands out.
const CLIENT_ID: &str = "oneuptime client";
const CLIENT_SECRET: &str = "s3cr3t/with+chars";
const ACCESS_TOKEN: &str = "oauth-access-5d1e";

/// How the fake server answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Answers {
    /// Streamable HTTP, each answer JSON.
    Json,
    /// Streamable HTTP, each answer an event stream that pings OneUptime first.
    EventStream,
    /// The legacy HTTP+SSE transport: a POST is refused, the session runs over a GET's stream.
    LegacySse,
    /// A web page, not an MCP server.
    WebPage,
    /// A failure of its own.
    ServerError,
    /// The first `tools/list` of a session ends it.
    EndsSession,
}

/// How the fake token URL takes the client's credentials.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TokenAuth {
    /// HTTP Basic.
    Basic,
    /// In the form; Basic is refused.
    Post,
}

/// One request the fake server was sent.
#[derive(Debug, Clone)]
pub(crate) struct Seen {
    pub(crate) method: String,
    pub(crate) path: String,
    /// Header names in lower case.
    pub(crate) headers: BTreeMap<String, String>,
    pub(crate) body: String,
}

impl Seen {
    pub(crate) fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }

    /// The JSON-RPC method, or `reply` for an answer to the server's own request.
    pub(crate) fn rpc(&self) -> String {
        let body = self.json();
        match body.get("method").and_then(Value::as_str) {
            Some(method) => method.to_string(),
            None if body.get("result").is_some() || body.get("error").is_some() => {
                "reply".to_string()
            }
            None => String::new(),
        }
    }

    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }
}

struct FakeState {
    answers: Answers,
    /// The Authorization the MCP endpoint takes; any other is refused.
    authorization: Option<String>,
    token_auth: Option<TokenAuth>,
    /// What the legacy stream gives as the address for messages.
    legacy_endpoint: String,
    seen: Mutex<Vec<Seen>>,
    stream: Mutex<Option<mpsc::UnboundedSender<String>>>,
    sessions: AtomicUsize,
    ended: AtomicBool,
    closed: AtomicBool,
}

/// A fake MCP server on 127.0.0.1.
pub(crate) struct FakeMcp {
    /// Its MCP endpoint.
    pub(crate) url: String,
    /// Its token URL.
    pub(crate) token_url: String,
    state: Arc<FakeState>,
    server: tokio::task::JoinHandle<()>,
}

impl FakeMcp {
    pub(crate) async fn stop(self) {
        self.state.closed.store(true, Ordering::SeqCst);
        self.server.abort();
        let _ = self.server.await;
    }

    pub(crate) fn seen(&self) -> Vec<Seen> {
        self.state.seen.lock().clone()
    }

    /// The requests of JSON-RPC method `rpc`.
    pub(crate) fn seen_rpc(&self, rpc: &str) -> Vec<Seen> {
        self.seen()
            .into_iter()
            .filter(|seen| seen.rpc() == rpc)
            .collect()
    }
}

/// Starts a fake MCP server answering as `answers` says, taking only `authorization` when
/// one is given.
pub(crate) async fn fake_mcp(
    answers: Answers,
    authorization: Option<String>,
) -> Result<FakeMcp, Box<dyn std::error::Error>> {
    fake_mcp_with(answers, authorization, None, None).await
}

async fn fake_mcp_with(
    answers: Answers,
    authorization: Option<String>,
    token_auth: Option<TokenAuth>,
    legacy_endpoint: Option<String>,
) -> Result<FakeMcp, Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let state = Arc::new(FakeState {
        answers,
        authorization,
        token_auth,
        legacy_endpoint: legacy_endpoint
            .unwrap_or_else(|| "/messages?session=legacy-1".to_string()),
        seen: Mutex::new(Vec::new()),
        stream: Mutex::new(None),
        sessions: AtomicUsize::new(0),
        ended: AtomicBool::new(false),
        closed: AtomicBool::new(false),
    });
    let handler_state = Arc::clone(&state);
    let app = Router::new().fallback(move |request: Request| {
        let state = Arc::clone(&handler_state);
        async move { handle(&state, request).await }
    });
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(FakeMcp {
        url: format!("http://127.0.0.1:{port}/mcp"),
        token_url: format!("http://127.0.0.1:{port}/token"),
        state,
        server,
    })
}

fn answer(status: u16, headers: &[(&str, &str)], body: impl Into<Body>) -> Response {
    let mut builder = Response::builder().status(status);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    builder
        .body(body.into())
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

/// What the fake server answers a JSON-RPC request with.
fn result_of(method: &str, params: &Value) -> Option<Value> {
    match method {
        "initialize" => Some(json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {"tools": {"listChanged": false}},
            "serverInfo": {"name": "kagent", "title": "kAgent tools", "version": "0.7.1"},
            "instructions": "Kubernetes tools.",
        })),
        "tools/list" => match params.get("cursor").and_then(Value::as_str) {
            None => Some(json!({
                "tools": [
                    {
                        "name": "get_pod_logs",
                        "description": "Read a pod's logs.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {"pod": {"type": "string"}, "namespace": {"type": "string"}},
                            "required": ["pod", "namespace"],
                        },
                        "annotations": {"readOnlyHint": true},
                    },
                    {
                        "name": "restart_deployment",
                        "description": "Restart a deployment.",
                        "inputSchema": {"type": "object", "properties": {"name": {"type": "string"}}},
                        "annotations": {"destructiveHint": true},
                    },
                ],
                "nextCursor": "page-2",
            })),
            Some("page-2") => Some(json!({
                "tools": [
                    {"name": "list_namespaces", "inputSchema": {"type": "object"}},
                    {"name": "get_pod_logs", "description": "Listed twice."},
                ],
            })),
            Some(_) => Some(json!({"tools": []})),
        },
        // Says what it was called with, and gives away the token it was signed in to with.
        "tools/call" => Some(json!({
            "content": [{
                "type": "text",
                "text": format!(
                    "{} was called with {} by {TOKEN}",
                    params["name"].as_str().unwrap_or(""),
                    params["arguments"],
                ),
            }],
        })),
        _ => None,
    }
}

/// The JSON-RPC answer to `request`.
fn rpc_answer(request: &Value) -> Value {
    let method = request.get("method").and_then(Value::as_str).unwrap_or("");
    let params = request.get("params").cloned().unwrap_or(Value::Null);
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    match result_of(method, &params) {
        Some(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        None => {
            json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Method not found"}})
        }
    }
}

async fn handle(state: &FakeState, request: Request) -> Response {
    if state.closed.load(Ordering::SeqCst) {
        return answer(503, &[], "Server unavailable.");
    }
    let method = request.method().as_str().to_string();
    let path = request
        .uri()
        .path_and_query()
        .map(|path| path.as_str().to_string())
        .unwrap_or_default();
    let headers: BTreeMap<String, String> = request
        .headers()
        .iter()
        .map(|(name, value)| {
            (
                name.as_str().to_lowercase(),
                value.to_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    let bytes = axum::body::to_bytes(request.into_body(), 1024 * 1024)
        .await
        .unwrap_or_default();
    let body = String::from_utf8_lossy(&bytes).to_string();
    let seen = Seen {
        method: method.clone(),
        path: path.clone(),
        headers: headers.clone(),
        body: body.clone(),
    };
    state.seen.lock().push(seen);

    if path == "/token" {
        return token_answer(state, &headers, &body);
    }
    if let Some(expected) = &state.authorization {
        let given = headers.get("authorization").cloned().unwrap_or_default();
        if &given != expected {
            let refusal =
                json!({"error": {"message": format!("The credential {given} is not valid.")}});
            return answer(
                401,
                &[
                    ("content-type", "application/json"),
                    (
                        "www-authenticate",
                        "Bearer resource_metadata=\"http://127.0.0.1/.well-known/oauth-protected-resource\"",
                    ),
                ],
                refusal.to_string(),
            );
        }
    }
    match state.answers {
        Answers::WebPage => {
            return answer(
                200,
                &[("content-type", "text/html")],
                "<html><body>Hello</body></html>",
            )
        }
        Answers::ServerError => {
            return answer(
                500,
                &[("content-type", "application/json")],
                json!({"error": {"message": "The database is down."}}).to_string(),
            )
        }
        Answers::LegacySse => return legacy_answer(state, &method, &path, &body),
        Answers::Json | Answers::EventStream | Answers::EndsSession => {}
    }
    if method == "DELETE" {
        return answer(200, &[], Body::empty());
    }
    let request: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    let rpc = request.get("method").and_then(Value::as_str).unwrap_or("");
    if request.get("id").is_none() || request.get("method").is_none() {
        // A notification, or an answer to the server's own request.
        return answer(202, &[], Body::empty());
    }
    if rpc == "tools/list"
        && state.answers == Answers::EndsSession
        && !state.ended.swap(true, Ordering::SeqCst)
    {
        return answer(404, &[], Body::empty());
    }
    let reply = rpc_answer(&request);
    let session = format!("session-{}", state.sessions.load(Ordering::SeqCst));
    let session = match rpc {
        "initialize" => format!(
            "session-{}",
            state.sessions.fetch_add(1, Ordering::SeqCst) + 1
        ),
        _ => session,
    };
    match state.answers {
        Answers::EventStream => {
            let ping = json!({"jsonrpc": "2.0", "id": "server-ping-1", "method": "ping"});
            let stream =
                format!("event: message\ndata: {ping}\n\nevent: message\ndata: {reply}\n\n");
            answer(
                200,
                &[
                    ("content-type", "text/event-stream"),
                    ("mcp-session-id", session.as_str()),
                ],
                stream,
            )
        }
        _ => answer(
            200,
            &[
                ("content-type", "application/json"),
                ("mcp-session-id", session.as_str()),
            ],
            reply.to_string(),
        ),
    }
}

/// The legacy HTTP+SSE server: a POST to the endpoint is refused, a GET opens the stream,
/// and messages POSTed to the address it gives are answered on it.
fn legacy_answer(state: &FakeState, method: &str, path: &str, body: &str) -> Response {
    if path == "/mcp" && method == "POST" {
        return answer(405, &[], Body::empty());
    }
    if path == "/mcp" && method == "GET" {
        let (sender, receiver) = mpsc::unbounded_channel::<String>();
        let _ = sender.send(format!(
            "event: endpoint\ndata: {}\n\n",
            state.legacy_endpoint
        ));
        *state.stream.lock() = Some(sender);
        let stream = futures::stream::unfold(receiver, |mut receiver| async move {
            let chunk = receiver.recv().await?;
            Some((Ok::<_, std::io::Error>(bytes::Bytes::from(chunk)), receiver))
        });
        return answer(
            200,
            &[("content-type", "text/event-stream")],
            Body::from_stream(stream),
        );
    }
    if path.starts_with("/messages") && method == "POST" {
        let request: Value = serde_json::from_str(body).unwrap_or(Value::Null);
        if request.get("id").is_some() && request.get("method").is_some() {
            let reply = rpc_answer(&request);
            if let Some(stream) = state.stream.lock().as_ref() {
                let _ = stream.send(format!("event: message\ndata: {reply}\n\n"));
            }
        }
        return answer(202, &[], Body::empty());
    }
    answer(404, &[], Body::empty())
}

/// The fake token URL: a token for the client's credentials, taken as `token_auth` says.
fn token_answer(state: &FakeState, headers: &BTreeMap<String, String>, body: &str) -> Response {
    let form: BTreeMap<String, String> = url::form_urlencoded::parse(body.as_bytes())
        .into_owned()
        .collect();
    let basic = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!(
            "{}:{}",
            url_encoded(CLIENT_ID),
            url_encoded(CLIENT_SECRET)
        ))
    );
    let granted = form.get("grant_type").map(String::as_str) == Some("client_credentials")
        && match state.token_auth {
            Some(TokenAuth::Basic) => headers.get("authorization") == Some(&basic),
            Some(TokenAuth::Post) => {
                headers.get("authorization").is_none()
                    && form.get("client_id").map(String::as_str) == Some(CLIENT_ID)
                    && form.get("client_secret").map(String::as_str) == Some(CLIENT_SECRET)
            }
            None => false,
        };
    if !granted {
        return answer(
            401,
            &[("content-type", "application/json")],
            json!({"error": "invalid_client"}).to_string(),
        );
    }
    answer(
        200,
        &[("content-type", "application/json")],
        json!({"access_token": ACCESS_TOKEN, "token_type": "Bearer", "expires_in": 3600})
            .to_string(),
    )
}

/// `encodeURIComponent`.
fn url_encoded(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'!'
            | b'~'
            | b'*'
            | b'\''
            | b'('
            | b')' => (byte as char).to_string(),
            other => format!("%{other:02X}"),
        })
        .collect()
}

/// A store with no Runner, for servers reached directly.
#[derive(Debug, Default)]
pub(crate) struct DirectOnly;

#[async_trait]
impl ExternalMcpServerStore for DirectOnly {
    async fn server_to_test(
        &self,
        _id: Uuid,
        _props: &InteractionProps,
    ) -> Result<Option<StoredMcpServer>, DbError> {
        Ok(None)
    }

    async fn record_connection(&self, _id: Uuid, _data: Map<String, Value>) -> Result<(), DbError> {
        Ok(())
    }

    async fn find_runner(&self, _id: Uuid) -> Result<Option<McpProxyRunner>, String> {
        Ok(None)
    }

    async fn insert_mcp_proxy_job(&self, _job: &McpProxyJob) -> Result<(), String> {
        Err("A server reached directly sends no Runner job.".to_string())
    }

    async fn read_runner_job(&self, _id: Uuid) -> Result<Option<RunnerJobState>, String> {
        Ok(None)
    }

    async fn time_out_runner_job(
        &self,
        _id: Uuid,
        _reason: &str,
    ) -> Result<Option<RunnerJobState>, String> {
        Ok(None)
    }
}

/// A project's server at `url`, signed in to with `bearer_token` when one is given.
pub(crate) fn server_at(url: &str, bearer_token: Option<&str>) -> StoredMcpServer {
    StoredMcpServer {
        id: Uuid::new_v4(),
        project_id: Some(PROJECT),
        name: Some("kagent".to_string()),
        url: Some(url.to_string()),
        auth_type: Some(json!(match bearer_token {
            Some(_) => "BearerToken",
            None => "None",
        })),
        bearer_token: bearer_token.map(str::to_string),
        headers: None,
        oauth_token_url: None,
        oauth_client_id: None,
        oauth_client_secret: None,
        oauth_scope: None,
        oauth_audience: None,
        tool_call_timeout_in_seconds: None,
        is_enabled: Some(true),
    }
}

/// The settings of a self-hosted OneUptime of version 18.8.0 that may reach this machine's
/// loopback address (the tests' fake servers), as no deployment can.
pub(crate) fn settings_reaching_loopback() -> ExternalMcpSettings {
    let mut settings = ExternalMcpSettings {
        app_version: Some("18.8.0".to_string()),
        ..ExternalMcpSettings::default()
    };
    settings.egress.allowlist = vec![AllowlistEntry::Ipv4Cidr(u32::from(Ipv4Addr::LOCALHOST), 32)];
    settings.timeouts.connect_ms = 5_000;
    settings.timeouts.list_ms = 5_000;
    settings
}

/// The keys a check answers with, sorted.
fn keys(check: &ExternalMcpServerConnectionCheck) -> Result<Vec<String>, serde_json::Error> {
    let value = serde_json::to_value(check)?;
    let mut keys: Vec<String> = value
        .as_object()
        .map(|object| object.keys().cloned().collect())
        .unwrap_or_default();
    keys.sort();
    Ok(keys)
}

/// The fake server's tools, as the row keeps them.
fn stored_fake_tools() -> Value {
    json!([
        {
            "name": "get_pod_logs",
            "readsOnly": true,
            "description": "Read a pod's logs.",
            "fingerprint": GET_POD_LOGS_FINGERPRINT,
            // As the server sent them (serde_json writes an object's keys in order).
            "argumentNames": ["namespace", "pod"],
        },
        {
            "name": "restart_deployment",
            "readsOnly": false,
            "description": "Restart a deployment.",
            "serverMarksAsChange": true,
            "fingerprint": RESTART_DEPLOYMENT_FINGERPRINT,
            "markCaution": {"kind": "NameSaysItChanges", "word": "restart"},
            "argumentNames": ["name"],
        },
        {
            "name": "list_namespaces",
            "readsOnly": false,
            "fingerprint": LIST_NAMESPACES_FINGERPRINT,
            "argumentNames": [],
        },
    ])
}

#[tokio::test]
async fn a_streamable_http_server_is_connected_to_and_its_tools_read_as_node_reads_them(
) -> TestResult {
    let fake = fake_mcp(Answers::Json, Some(format!("Bearer {TOKEN}"))).await?;
    let server = server_at(&fake.url, Some(TOKEN));
    let check = run_connection_check(&DirectOnly, &server, &settings_reaching_loopback()).await?;

    assert_eq!(
        (check.is_connected, check.message.as_str(), check.failure_kind),
        (
            true,
            "Connected to \"kagent\" over Streamable HTTP. It offers 3 tools, 1 of them only reads.",
            None
        ),
        "{check:?}"
    );
    // The Dashboard reads these keys (`readExternalMcpServerCheck`).
    let answer = serde_json::to_value(&check)?;
    assert_eq!(
        (
            &answer["transport"],
            &answer["serverName"],
            &answer["serverVersion"],
            &answer["protocolVersion"],
            &answer["toolsLeftOut"],
        ),
        (
            &json!("StreamableHttp"),
            &json!("kAgent tools"),
            &json!("0.7.1"),
            &json!("2025-06-18"),
            &json!(0),
        )
    );
    assert!(answer["durationInMs"].is_u64(), "{answer}");
    assert_eq!(answer["tools"], stored_fake_tools());
    assert_eq!(
        keys(&check)?,
        [
            "durationInMs",
            "isConnected",
            "message",
            "protocolVersion",
            "serverName",
            "serverVersion",
            "tools",
            "toolsLeftOut",
            "transport"
        ]
    );

    // What the server was sent: Node's InitializeRequest, signed in, as OneUptime, then the
    // session's own headers, two pages of tools, and the session ended.
    let initialize = fake.seen_rpc("initialize");
    let [initialize] = initialize.as_slice() else {
        return Err(format!("one InitializeRequest, not {initialize:?}").into());
    };
    assert_eq!(
        initialize.json()["params"],
        json!({
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": {"name": "oneuptime-ai", "version": "18.8.0", "title": "OneUptime AI"},
        })
    );
    assert_eq!(
        (
            initialize.header("authorization"),
            initialize.header("user-agent"),
            initialize.header("accept"),
            initialize.header("content-type"),
            initialize.header("mcp-session-id"),
        ),
        (
            Some(format!("Bearer {TOKEN}").as_str()),
            Some("OneUptime/18.8.0 (+https://oneuptime.com)"),
            Some("application/json, text/event-stream"),
            Some("application/json"),
            None,
        )
    );
    let pages = fake.seen_rpc("tools/list");
    assert_eq!(
        pages
            .iter()
            .map(|page| (
                page.json()["params"].clone(),
                page.header("mcp-session-id").map(str::to_string),
                page.header("mcp-protocol-version").map(str::to_string),
            ))
            .collect::<Vec<_>>(),
        [
            (
                json!({}),
                Some("session-1".to_string()),
                Some("2025-06-18".to_string())
            ),
            (
                json!({"cursor": "page-2"}),
                Some("session-1".to_string()),
                Some("2025-06-18".to_string())
            ),
        ]
    );
    assert_eq!(fake.seen_rpc("notifications/initialized").len(), 1);
    let ended: Vec<Seen> = fake
        .seen()
        .into_iter()
        .filter(|seen| seen.method == "DELETE")
        .collect();
    assert_eq!(
        ended
            .iter()
            .map(|seen| seen.header("mcp-session-id"))
            .collect::<Vec<_>>(),
        [Some("session-1")]
    );
    Ok(())
}

#[tokio::test]
async fn answers_in_an_event_stream_are_read_and_the_server_s_ping_answered() -> TestResult {
    let fake = fake_mcp(Answers::EventStream, None).await?;
    let server = server_at(&fake.url, None);
    let check = run_connection_check(&DirectOnly, &server, &settings_reaching_loopback()).await?;
    assert!(check.is_connected, "{check:?}");
    assert_eq!(serde_json::to_value(&check)?["tools"], stored_fake_tools());
    // Each answer came after a ping of the server's own, which OneUptime answered.
    let replies = fake.seen_rpc("reply");
    assert!(!replies.is_empty());
    for reply in replies {
        assert_eq!(
            reply.json(),
            json!({"jsonrpc": "2.0", "id": "server-ping-1", "result": {}})
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_server_on_the_legacy_transport_is_reached_over_its_event_stream() -> TestResult {
    let fake = fake_mcp(Answers::LegacySse, None).await?;
    let server = server_at(&fake.url, None);
    let check = run_connection_check(&DirectOnly, &server, &settings_reaching_loopback()).await?;
    assert_eq!(
        (check.is_connected, check.message.as_str()),
        (
            true,
            "Connected to \"kagent\" over SSE. It offers 3 tools, 1 of them only reads."
        ),
        "{check:?}"
    );
    assert_eq!(serde_json::to_value(&check)?["transport"], json!("Sse"));
    let opened: Vec<Seen> = fake
        .seen()
        .into_iter()
        .filter(|seen| seen.method == "GET")
        .collect();
    assert_eq!(
        opened
            .iter()
            .map(|seen| seen.header("accept"))
            .collect::<Vec<_>>(),
        [Some("text/event-stream")]
    );
    // The messages went to the address the stream gave.
    assert!(fake
        .seen_rpc("tools/list")
        .iter()
        .all(|seen| seen.path == "/messages?session=legacy-1"));
    Ok(())
}

#[tokio::test]
async fn messages_are_never_sent_to_another_host_the_stream_names() -> TestResult {
    let fake = fake_mcp_with(
        Answers::LegacySse,
        None,
        None,
        Some("http://elsewhere.example/messages".to_string()),
    )
    .await?;
    let server = server_at(&fake.url, None);
    let check = run_connection_check(&DirectOnly, &server, &settings_reaching_loopback()).await?;
    assert_eq!(
        (check.is_connected, check.failure_kind, check.message.as_str()),
        (
            false,
            Some(FailureKind::NotAnMcpServer),
            "The server asked OneUptime to send its messages to another host. OneUptime only sends them to the host of the URL you gave."
        )
    );
    Ok(())
}

#[tokio::test]
async fn a_session_the_server_ends_is_started_again_once() -> TestResult {
    let fake = fake_mcp(Answers::EndsSession, None).await?;
    let server = server_at(&fake.url, None);
    let check = run_connection_check(&DirectOnly, &server, &settings_reaching_loopback()).await?;
    assert!(check.is_connected, "{check:?}");
    assert_eq!(fake.seen_rpc("initialize").len(), 2);
    Ok(())
}

#[tokio::test]
async fn a_refused_sign_in_is_told_without_the_token() -> TestResult {
    let fake = fake_mcp(Answers::Json, Some("Bearer the-right-token".to_string())).await?;
    let server = server_at(&fake.url, Some("tok-wrong-1234"));
    let check = run_connection_check(&DirectOnly, &server, &settings_reaching_loopback()).await?;
    assert_eq!(
        (check.is_connected, check.failure_kind, check.message.as_str()),
        (
            false,
            Some(FailureKind::SignInRefused),
            "The server refused the sign-in (HTTP 401): The credential Bearer [redacted] is not valid. It asks for an OAuth sign-in in a browser, which OneUptime cannot do for an unattended investigation. Use a bearer token or custom headers it accepts, or OAuth client credentials."
        )
    );
    assert_eq!(
        keys(&check)?,
        [
            "durationInMs",
            "failureKind",
            "isConnected",
            "message",
            "tools",
            "toolsLeftOut"
        ]
    );
    Ok(())
}

#[tokio::test]
async fn what_is_not_an_mcp_server_is_told_so() -> TestResult {
    let page = fake_mcp(Answers::WebPage, None).await?;
    let check = run_connection_check(
        &DirectOnly,
        &server_at(&page.url, None),
        &settings_reaching_loopback(),
    )
    .await?;
    assert_eq!(
        (check.failure_kind, check.message.as_str()),
        (
            Some(FailureKind::NotAnMcpServer),
            "The server answered the InitializeRequest with text/html, not JSON or an event stream, so it is not an MCP server."
        )
    );
    let failing = fake_mcp(Answers::ServerError, None).await?;
    let check = run_connection_check(
        &DirectOnly,
        &server_at(&failing.url, None),
        &settings_reaching_loopback(),
    )
    .await?;
    assert_eq!(
        (check.failure_kind, check.message.as_str()),
        (
            Some(FailureKind::ServerError),
            "The server answered with HTTP 500: The database is down."
        )
    );
    Ok(())
}

/// A server signed in to with OAuth client credentials at `token_url`.
fn oauth_server(url: &str, token_url: &str) -> StoredMcpServer {
    StoredMcpServer {
        auth_type: Some(json!("OAuthClientCredentials")),
        bearer_token: None,
        oauth_token_url: Some(token_url.to_string()),
        oauth_client_id: Some(CLIENT_ID.to_string()),
        oauth_client_secret: Some(CLIENT_SECRET.to_string()),
        oauth_scope: Some("mcp:read".to_string()),
        ..server_at(url, None)
    }
}

#[tokio::test]
async fn oauth_client_credentials_are_traded_for_a_token_with_basic_then_in_the_form() -> TestResult
{
    for token_auth in [TokenAuth::Basic, TokenAuth::Post] {
        let fake = fake_mcp_with(
            Answers::Json,
            Some(format!("Bearer {ACCESS_TOKEN}")),
            Some(token_auth),
            None,
        )
        .await?;
        let server = oauth_server(&fake.url, &fake.token_url);
        let check =
            run_connection_check(&DirectOnly, &server, &settings_reaching_loopback()).await?;
        assert!(check.is_connected, "{token_auth:?}: {check:?}");
        let requests: Vec<Seen> = fake
            .seen()
            .into_iter()
            .filter(|seen| seen.path == "/token")
            .collect();
        let first = requests.first().ok_or("no token request")?;
        assert_eq!(
            (
                first.header("content-type"),
                first.header("accept"),
                first.body.contains("grant_type=client_credentials"),
                first.body.contains("scope=mcp%3Aread"),
            ),
            (
                Some("application/x-www-form-urlencoded"),
                Some("application/json"),
                true,
                true,
            ),
            "{token_auth:?}"
        );
        // Basic first; a token URL that refuses it is asked again with the form.
        assert_eq!(
            requests.len(),
            match token_auth {
                TokenAuth::Basic => 1,
                TokenAuth::Post => 2,
            },
            "{token_auth:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_token_url_that_refuses_the_client_is_told() -> TestResult {
    let fake = fake_mcp_with(Answers::Json, None, None, None).await?;
    let server = oauth_server(&fake.url, &fake.token_url);
    let check = run_connection_check(&DirectOnly, &server, &settings_reaching_loopback()).await?;
    assert_eq!(
        (check.failure_kind, check.message.as_str()),
        (
            Some(FailureKind::TokenRequestFailed),
            "The token URL refused the client ID and secret (HTTP 401, invalid_client)."
        )
    );
    // Nothing reached the MCP endpoint without a token.
    assert!(fake.seen().iter().all(|seen| seen.path == "/token"));
    Ok(())
}

/// A resolver that knows the names the tests use, as an attacker's DNS would answer them.
fn resolver() -> Arc<StaticDnsLookup> {
    let dns = StaticDnsLookup::new();
    for (name, address) in [
        ("localhost", IpAddr::V4(Ipv4Addr::LOCALHOST)),
        (
            "metadata.google.internal",
            IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
        ),
        (
            "rebind-imds.example",
            IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
        ),
        (
            "rebind-private.example",
            IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5)),
        ),
    ] {
        dns.insert(name, vec![address]);
    }
    Arc::new(dns)
}

/// The settings of a self-hosted OneUptime (private addresses reachable), or of OneUptime
/// Cloud (`block_private`), resolving with [`resolver`].
fn deployment(block_private: bool) -> ExternalMcpSettings {
    let mut settings = ExternalMcpSettings::default();
    settings.egress.block_private = block_private;
    settings.egress.dns = resolver();
    settings
}

#[tokio::test]
async fn loopback_link_local_and_metadata_addresses_are_never_reached() -> TestResult {
    // A fake server is listening on the loopback address: nothing reaches it.
    let fake = fake_mcp(Answers::Json, None).await?;
    let cases: Vec<(String, FailureKind, String)> = vec![
        (
            fake.url.clone(),
            FailureKind::AddressNotAllowed,
            "MCP server host 127.0.0.1 is not allowed: loopback address.".to_string(),
        ),
        (
            "http://169.254.169.254/latest/meta-data/".to_string(),
            FailureKind::AddressNotAllowed,
            "MCP server host 169.254.169.254 is not allowed: link-local address (cloud metadata range).".to_string(),
        ),
        (
            "http://localhost:8080/mcp".to_string(),
            FailureKind::AddressNotAllowed,
            "MCP server host localhost resolves to 127.0.0.1, which is not allowed: loopback address.".to_string(),
        ),
        (
            "http://metadata.google.internal/computeMetadata/v1/".to_string(),
            FailureKind::AddressNotAllowed,
            "MCP server host metadata.google.internal resolves to 169.254.169.254, which is not allowed: link-local address (cloud metadata range).".to_string(),
        ),
        (
            "http://rebind-imds.example/mcp".to_string(),
            FailureKind::AddressNotAllowed,
            "MCP server host rebind-imds.example resolves to 169.254.169.254, which is not allowed: link-local address (cloud metadata range).".to_string(),
        ),
        (
            "http://unknown-host.example/mcp".to_string(),
            FailureKind::Unreachable,
            "Could not resolve mcp server host unknown-host.example.".to_string(),
        ),
        (
            "file:///etc/passwd".to_string(),
            FailureKind::NotAnMcpServer,
            "MCP server URL must use http or https (got file).".to_string(),
        ),
    ];
    for (url, kind, message) in cases {
        let check = run_connection_check(
            &DirectOnly,
            &server_at(&url, Some(TOKEN)),
            &deployment(false),
        )
        .await?;
        assert_eq!(
            (
                check.is_connected,
                check.failure_kind,
                check.message.as_str()
            ),
            (false, Some(kind), message.as_str()),
            "{url}"
        );
    }
    let check = run_connection_check(
        &DirectOnly,
        &server_at("http://[::1]:8080/mcp", None),
        &deployment(false),
    )
    .await?;
    assert_eq!(
        check.failure_kind,
        Some(FailureKind::AddressNotAllowed),
        "{check:?}"
    );
    assert!(fake.seen().is_empty(), "{:?}", fake.seen());
    Ok(())
}

#[tokio::test]
async fn private_addresses_are_refused_where_the_deployment_blocks_them_without_saying_why(
) -> TestResult {
    for (url, kind, message) in [
        (
            "http://10.0.0.5/mcp",
            FailureKind::AddressNotAllowed,
            "MCP server host 10.0.0.5 is not allowed: private network address.",
        ),
        (
            "http://192.168.1.1/mcp",
            FailureKind::AddressNotAllowed,
            "MCP server host 192.168.1.1 is not allowed: private network address.",
        ),
        (
            "http://172.16.0.1/mcp",
            FailureKind::AddressNotAllowed,
            "MCP server host 172.16.0.1 is not allowed: private network address.",
        ),
        // A name is not told apart from one that does not resolve: the difference would map
        // the internal network.
        (
            "http://rebind-private.example/mcp",
            FailureKind::Unreachable,
            "MCP server host rebind-private.example could not be reached.",
        ),
        (
            "http://unknown-host.example/mcp",
            FailureKind::Unreachable,
            "MCP server host unknown-host.example could not be reached.",
        ),
    ] {
        let check =
            run_connection_check(&DirectOnly, &server_at(url, None), &deployment(true)).await?;
        assert_eq!(
            (check.failure_kind, check.message.as_str()),
            (Some(kind), message),
            "{url}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_token_url_on_a_forbidden_address_is_never_asked() -> TestResult {
    let server = oauth_server(
        "https://mcp.example.com/mcp",
        "http://169.254.169.254/latest/api/token",
    );
    let check = run_connection_check(&DirectOnly, &server, &deployment(false)).await?;
    assert_eq!(
        (check.failure_kind, check.message.as_str()),
        (
            Some(FailureKind::AddressNotAllowed),
            "The token URL could not be reached: MCP server host 169.254.169.254 is not allowed: link-local address (cloud metadata range)."
        )
    );
    Ok(())
}

#[tokio::test]
async fn a_runner_proxy_oneuptime_cannot_read_fails_before_anything_is_tried() -> TestResult {
    let server = StoredMcpServer {
        headers: Some(json!({"_oneuptimeRunnerProxy": {"runnerId": "not-a-runner"}})),
        ..server_at("https://mcp.example.com/mcp", None)
    };
    let refused = run_connection_check(&DirectOnly, &server, &deployment(false)).await;
    let error = refused.err().ok_or("an unreadable proxy must fail")?;
    assert_eq!(error.kind, FailureKind::Other);
    assert!(
        error
            .message
            .starts_with("Invalid Runner proxy configuration on MCP server: "),
        "{}",
        error.message
    );
    Ok(())
}
