//! Local Axum HTTP/SSE mock-server tests covering `external_mcp/client.rs`.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::Router;
use futures::stream;
use ou_http_kit::ssrf::AllowlistEntry;
use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

use super::*;
use crate::external_mcp::settings::ExternalMcpServerAuthType;
use crate::external_mcp::sign_in::SignInSettings;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn loopback_egress() -> McpEgress {
    McpEgress {
        block_private: false,
        allowlist: AllowlistEntry::parse("127.0.0.1/32").into_iter().collect(),
        ..McpEgress::default()
    }
}

fn bearer_sign_in() -> SignIn {
    SignIn::new(
        SignInSettings {
            auth_type: ExternalMcpServerAuthType::BearerToken,
            bearer_token: Some("secret-bearer-token-123".to_string()),
            headers: Vec::new(),
            oauth: None,
        },
        "test-cache-key".to_string(),
        Duration::from_secs(5),
    )
}

fn client_settings<'a>(
    url: String,
    egress: &'a McpEgress,
    sign_in: &'a SignIn,
) -> ClientSettings<'a> {
    ClientSettings {
        url,
        egress,
        sign_in,
        user_agent: "OneUptime-Test/1.0".to_string(),
        client_info: ClientInfo {
            name: "oneuptime-ai".to_string(),
            version: "1.0.0".to_string(),
            title: Some("OneUptime AI".to_string()),
        },
        connect_timeout: Duration::from_secs(3),
        list_timeout: Duration::from_secs(3),
        max_bytes: 256 * 1024,
    }
}

async fn spawn_router(app: Router) -> Result<String, Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(format!("http://127.0.0.1:{}", addr.port()))
}

#[derive(Default)]
struct StreamableState {
    post_count: AtomicUsize,
    delete_called: AtomicBool,
    replies_seen: Mutex<Vec<Value>>,
    force_404_once: AtomicBool,
    force_404_always: AtomicBool,
}

async fn streamable_post(
    State(state): State<Arc<StreamableState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    state.post_count.fetch_add(1, Ordering::SeqCst);
    let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    let method = parsed.get("method").and_then(Value::as_str).unwrap_or("");
    let id = parsed.get("id").cloned().unwrap_or(Value::Null);

    // Record replies sent by client to server-initiated requests.
    if method.is_empty() && (parsed.get("result").is_some() || parsed.get("error").is_some()) {
        state.replies_seen.lock().push(parsed);
        return StatusCode::ACCEPTED.into_response();
    }

    if method == "initialize" {
        // Respond as an SSE stream containing a server ping, an unknown server request, and the initialize response!
        let ping = json!({"jsonrpc":"2.0","id":"srv-1","method":"ping"});
        let unknown = json!({"jsonrpc":"2.0","id":"srv-2","method":"roots/list"});
        let notif = json!({"jsonrpc":"2.0","method":"notifications/progress"});
        let answer = json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": "2025-11-25",
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "stream-mcp", "title": "Stream MCP", "version": "1.2" },
                "instructions": "Ready"
            }
        });
        let sse_body = format!(
            "event: custom\ndata: ignored\n\nevent: message\ndata: {ping}\n\nevent: message\ndata: {unknown}\n\nevent: message\ndata: {notif}\n\nevent: message\ndata: {answer}\n\n"
        );
        return (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "text/event-stream"),
                (header::HeaderName::from_static("mcp-session-id"), "sess-1"),
            ],
            sse_body,
        )
            .into_response();
    }

    if method == "notifications/initialized" {
        return StatusCode::ACCEPTED.into_response();
    }

    // Simulate session-ended HTTP 404 when Mcp-Session-Id is sent.
    if headers.get("mcp-session-id").is_some()
        && (state.force_404_always.load(Ordering::SeqCst)
            || state.force_404_once.swap(false, Ordering::SeqCst))
    {
        return (StatusCode::NOT_FOUND, "session expired").into_response();
    }

    if method == "tools/list" {
        let cursor = parsed
            .get("params")
            .and_then(|p| p.get("cursor"))
            .and_then(Value::as_str);
        let resp = if cursor.is_none() {
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "tools": [{ "name": "t1", "description": "Tool 1", "inputSchema": {"type": "object"} }],
                    "nextCursor": "c2"
                }
            })
        } else {
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "tools": [
                        { "name": "t1", "description": "Dup", "inputSchema": {"type": "object"} },
                        { "name": "t2", "description": "Tool 2", "inputSchema": {"type": "object"} }
                    ]
                }
            })
        };
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json")],
            resp.to_string(),
        )
            .into_response();
    }

    if method == "tools/call" {
        let name = parsed
            .get("params")
            .and_then(|p| p.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let resp = if name == "rpc_error" {
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32005, "message": "failed with secret-bearer-token-123" }
            })
        } else {
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "content": [{"type": "text", "text": "ok"}] }
            })
        };
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json")],
            resp.to_string(),
        )
            .into_response();
    }

    StatusCode::BAD_REQUEST.into_response()
}

async fn streamable_delete(State(state): State<Arc<StreamableState>>) -> StatusCode {
    state.delete_called.store(true, Ordering::SeqCst);
    StatusCode::NO_CONTENT
}

#[tokio::test]
async fn covers_streamable_http_sse_replies_session_reconnect_errors_and_close() -> TestResult {
    let state = Arc::new(StreamableState::default());
    let app = Router::new()
        .route("/mcp", post(streamable_post).delete(streamable_delete))
        .with_state(Arc::clone(&state));
    let base = spawn_router(app).await?;
    let egress = loopback_egress();
    let sign_in = bearer_sign_in();
    let mut client = DirectClient::new(client_settings(format!("{base}/mcp"), &egress, &sign_in));

    assert_eq!(McpTransport::StreamableHttp.as_str(), "StreamableHttp");
    assert_eq!(McpTransport::StreamableHttp.title(), "Streamable HTTP");
    assert_eq!(McpTransport::Sse.as_str(), "Sse");
    assert_eq!(McpTransport::Sse.title(), "SSE");

    // 1. Connect over Streamable HTTP with SSE answer + server ping/unknown request replies!
    let hs = client.connect().await?;
    assert_eq!(hs.transport, McpTransport::StreamableHttp);
    assert_eq!(hs.server_name.as_deref(), Some("stream-mcp"));
    assert_eq!(hs.instructions.as_deref(), Some("Ready"));
    assert_eq!(state.replies_seen.lock().len(), 2);

    // 2. Session-ended HTTP 404 reconnects transparently on list_tools across 2 pages!
    state.force_404_once.store(true, Ordering::SeqCst);
    let listed = client.list_tools().await?;
    assert!(listed.is_complete);
    assert_eq!(listed.tools.len(), 2);

    // 3. call_tool success and JSON-RPC error with secret redaction.
    let ok_res = client
        .call_tool("t1", JsJson::Object(Vec::new()), Duration::from_secs(2))
        .await?;
    assert!(matches!(ok_res, JsJson::Object(_)));
    let rpc_err = client
        .call_tool(
            "rpc_error",
            JsJson::Object(Vec::new()),
            Duration::from_secs(2),
        )
        .await
        .err()
        .ok_or("expected rpc error")?;
    assert_eq!(rpc_err.kind, FailureKind::ServerError);
    assert!(rpc_err.message.contains("[redacted]"));
    assert_eq!(rpc_err.rpc_code, Some(-32005.0));

    // 4. Double HTTP 404 after reconnect -> ServerError(404).
    state.force_404_always.store(true, Ordering::SeqCst);
    let double_404 = client
        .call_tool("t1", JsJson::Object(Vec::new()), Duration::from_secs(2))
        .await
        .err()
        .ok_or("expected double 404")?;
    assert_eq!(double_404.status, Some(404));
    assert_eq!(double_404.kind, FailureKind::ServerError);

    // 5. close() sends DELETE and is idempotent; closed client refuses connect().
    state.force_404_always.store(false, Ordering::SeqCst);
    let _ = client.connect().await?;
    client.close().await;
    client.close().await;
    assert!(state.delete_called.load(Ordering::SeqCst));
    assert!(client.connect().await.is_err());

    Ok(())
}

#[derive(Default)]
struct LegacySseState {
    tx: Mutex<Option<mpsc::UnboundedSender<Result<String, std::io::Error>>>>,
    replies: Mutex<Vec<Value>>,
}

async fn legacy_post_refuse() -> StatusCode {
    StatusCode::METHOD_NOT_ALLOWED
}

async fn legacy_sse_stream(State(state): State<Arc<LegacySseState>>) -> Response {
    let (tx, rx) = mpsc::unbounded_channel::<Result<String, std::io::Error>>();
    let _ = tx.send(Ok("event: endpoint\ndata: /messages\n\n".to_string()));
    *state.tx.lock() = Some(tx);

    let stream = stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/event-stream")],
        Body::from_stream(stream),
    )
        .into_response()
}

async fn legacy_post_message(State(state): State<Arc<LegacySseState>>, body: String) -> StatusCode {
    let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    let method = parsed.get("method").and_then(Value::as_str).unwrap_or("");
    let id = parsed.get("id").cloned().unwrap_or(Value::Null);
    if method.is_empty() {
        state.replies.lock().push(parsed);
        return StatusCode::ACCEPTED;
    }
    if let Some(tx) = state.tx.lock().as_ref() {
        if method == "initialize" {
            let ping = json!({"jsonrpc":"2.0","id":"sse-ping","method":"ping"});
            let answer = json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "legacy-sse" }
                }
            });
            let _ = tx.send(Ok(format!(
                "event: message\ndata: {ping}\n\nevent: message\ndata: {answer}\n\n"
            )));
        } else if method == "tools/list" {
            let answer = json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": "Method not found" }
            });
            let _ = tx.send(Ok(format!("event: message\ndata: {answer}\n\n")));
        } else if method == "tools/call" {
            let answer = json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "ok": true }
            });
            let _ = tx.send(Ok(format!("event: message\ndata: {answer}\n\n")));
        }
    }
    StatusCode::ACCEPTED
}

#[tokio::test]
async fn covers_legacy_sse_fallback_oauth_refusal_http_errors_and_timeouts() -> TestResult {
    // 1. Full legacy HTTP+SSE flow: POST 405 -> GET SSE -> endpoint -> initialize (with ping reply) ->
    //    tools/list METHOD_NOT_FOUND -> tools/call over SSE -> close!
    let sse_state = Arc::new(LegacySseState::default());
    let app = Router::new()
        .route("/sse", post(legacy_post_refuse).get(legacy_sse_stream))
        .route("/messages", post(legacy_post_message))
        .route(
            "/oauth-401",
            post(|| async {
                (
                    StatusCode::UNAUTHORIZED,
                    [(
                        header::WWW_AUTHENTICATE,
                        r#"Bearer resource_metadata="https://auth.example/.well-known""#,
                    )],
                    r#"{"error":{"message":"token secret-bearer-token-123 rejected"}}"#,
                )
            }),
        )
        .route(
            "/err-500",
            post(|| async {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "backend crashed with secret-bearer-token-123",
                )
            }),
        )
        .route(
            "/bad-ct",
            post(|| async {
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "text/html")],
                    "<html>not mcp</html>",
                )
            }),
        )
        .route(
            "/bad-json-id",
            post(|| async {
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "application/json")],
                    r#"{"jsonrpc":"2.0","id":999,"result":{}}"#,
                )
            }),
        )
        .route(
            "/sse-eof",
            post(|| async {
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "text/event-stream")],
                    "event: message\ndata: {}\n\n",
                )
            }),
        )
        .route(
            "/cross-origin-sse",
            post(|| async { StatusCode::BAD_REQUEST }).get(|| async {
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "text/event-stream")],
                    "event: endpoint\ndata: https://evil.example/messages\n\n",
                )
            }),
        )
        .route(
            "/sse-server-req",
            post(|| async { StatusCode::BAD_REQUEST }).get(|| async {
                let (tx, rx) = mpsc::channel::<Result<String, std::io::Error>>(4);
                let _ = tx
                    .send(Ok("event: endpoint\ndata: /sse-req-messages\n\n".to_string()))
                    .await;
                let _ = tx
                    .send(Ok(
                        "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":77,\"method\":\"ping\",\"params\":{}}\n\n"
                            .to_string(),
                    ))
                    .await;
                drop(tx);
                let stream = futures::stream::unfold(rx, |mut rx| async move {
                    rx.recv().await.map(|item| (item, rx))
                });
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "text/event-stream")],
                    Body::from_stream(stream),
                )
            }),
        )
        .route("/sse-req-messages", post(|| async { StatusCode::ACCEPTED }))
        .route(
            "/sse-post-err",
            post(|| async { StatusCode::BAD_REQUEST }).get(|| async {
                let (tx, rx) = mpsc::channel::<Result<String, std::io::Error>>(4);
                let _ = tx
                    .send(Ok("event: endpoint\ndata: /sse-err-messages\n\n".to_string()))
                    .await;
                let stream = futures::stream::unfold(rx, |mut rx| async move {
                    rx.recv().await.map(|item| (item, rx))
                });
                let _keep = tx;
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "text/event-stream")],
                    Body::from_stream(stream),
                )
            }),
        )
        .route(
            "/sse-err-messages",
            post(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
        )
        .route(
            "/non-sse-fallback",
            post(|| async { StatusCode::BAD_REQUEST }).get(|| async {
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "text/plain")],
                    "hello",
                )
            }),
        )
        .route(
            "/slow",
            post(|| async {
                tokio::time::sleep(Duration::from_millis(400)).await;
                StatusCode::OK
            }),
        )
        .with_state(Arc::clone(&sse_state));

    let base = spawn_router(app).await?;
    let egress = loopback_egress();
    let sign_in = bearer_sign_in();

    let mut sse_client =
        DirectClient::new(client_settings(format!("{base}/sse"), &egress, &sign_in));
    let hs = sse_client.connect().await?;
    assert_eq!(hs.transport, McpTransport::Sse);
    assert_eq!(hs.server_name.as_deref(), Some("legacy-sse"));
    // list_tools handles METHOD_NOT_FOUND gracefully.
    let tools = sse_client.list_tools().await?;
    assert!(tools.is_complete && tools.tools.is_empty());
    // call_tool over SSE works.
    let called = sse_client
        .call_tool("ping", JsJson::Object(Vec::new()), Duration::from_secs(2))
        .await?;
    assert!(matches!(called, JsJson::Object(_)));
    sse_client.close().await;

    // 2. 401 with WWW-Authenticate: resource_metadata -> SignInRefused with OAuth hint & redacted excerpt.
    let mut c401 = DirectClient::new(client_settings(
        format!("{base}/oauth-401"),
        &egress,
        &sign_in,
    ));
    let e401 = c401.connect().await.err().ok_or("expected 401")?;
    assert_eq!(e401.kind, FailureKind::SignInRefused);
    assert!(e401.message.contains("OAuth sign-in in a browser"));
    assert!(e401.message.contains("[redacted]"));

    // 3. 500 -> ServerError with redacted excerpt.
    let mut c500 = DirectClient::new(client_settings(
        format!("{base}/err-500"),
        &egress,
        &sign_in,
    ));
    let e500 = c500.connect().await.err().ok_or("expected 500")?;
    assert_eq!(e500.kind, FailureKind::ServerError);
    assert!(e500.message.contains("[redacted]"));

    // 4. HTML content-type, mismatched JSON-RPC id, SSE EOF before answer, cross-origin SSE endpoint, non-SSE fallback.
    for path in [
        "/bad-ct",
        "/bad-json-id",
        "/sse-eof",
        "/cross-origin-sse",
        "/non-sse-fallback",
    ] {
        let mut c = DirectClient::new(client_settings(format!("{base}{path}"), &egress, &sign_in));
        let err = c.connect().await.err().ok_or("expected failure")?;
        assert_eq!(
            err.kind,
            FailureKind::NotAnMcpServer,
            "path={path}: {err:?}"
        );
    }

    // 5. Connect timeout!
    let mut slow_settings = client_settings(format!("{base}/slow"), &egress, &sign_in);
    slow_settings.connect_timeout = Duration::from_millis(50);
    let mut c_slow = DirectClient::new(slow_settings);
    let err_to = c_slow.connect().await.err().ok_or("expected timeout")?;
    assert_eq!(err_to.kind, FailureKind::TimedOut);

    // 6. Helper edge cases: read_handshake without protocolVersion, read_messages invalid JSON,
    //    SigningIn flag + until() waiting while signing_in is true.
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

    // 7. Legacy SSE: server-initiated ping handled by reply_sse then stream closes -> Unreachable;
    //    POST message 500 -> ServerError!
    let mut c_req = DirectClient::new(client_settings(
        format!("{base}/sse-server-req"),
        &egress,
        &sign_in,
    ));
    let err_eof = c_req.connect().await.err().ok_or("expected eof")?;
    assert_eq!(err_eof.kind, FailureKind::Unreachable);

    let mut c_post_err = DirectClient::new(client_settings(
        format!("{base}/sse-post-err"),
        &egress,
        &sign_in,
    ));
    let err_post = c_post_err
        .connect()
        .await
        .err()
        .ok_or("expected post err")?;
    assert_eq!(err_post.kind, FailureKind::ServerError);

    // 8. resolve_sse_endpoint invalid URL
    let c_bad_ep = DirectClient::new(client_settings("not a url".to_string(), &egress, &sign_in));
    assert!(c_bad_ep.resolve_sse_endpoint("/msg").is_err());

    Ok(())
}
