//! `POST|GET|DELETE /mcp`, the events routes and the REST helpers, pinned to the Node handler in
//! `packages/App/FeatureSet/MCP/Handlers/RouteHandler.ts` and `Utils/TransportNegotiation.ts`
//! where the Rust transport is meant to behave as Node does.

use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::middleware::from_fn;
use axum::routing::get;
use axum::Router;
use http_body_util::BodyExt as _;
use ou_db_pg::UserPermission;
use ou_mcp::*;
use ou_runtime::answer_memory;
use ou_runtime::requests::work_to_the_end;
use ou_security::DEFAULT_REQUEST_BODY_BYTES;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use tokio::sync::Barrier;
use tower::ServiceExt as _;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    text: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.text).unwrap_or(Value::Null)
    }
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }
}

async fn call(
    app: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: impl Into<Body>,
) -> Result<Reply, Box<dyn std::error::Error>> {
    let mut builder = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let resp = app.clone().oneshot(builder.body(body.into())?).await?;
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = resp.into_body().collect().await?.to_bytes();
    Ok(Reply {
        status,
        headers,
        text: String::from_utf8_lossy(&bytes).into_owned(),
    })
}

fn app_with(oauth_disabled: bool, policy: WritePolicy) -> (Arc<McpState>, Router) {
    let mut cfg = McpOAuthConfig::new("https", "mcp.oneuptime.test", "signing-key");
    cfg.disabled = oauth_disabled;
    let api_keys = Arc::new(InMemoryApiKeyVerifier::new());
    api_keys.insert(
        "rw-key",
        ApiKeyIdentity {
            project_id: Some("proj-1".to_string()),
            key_id: None,
            key_name: "RW Key".to_string(),
            permissions: vec![UserPermission::allow("ProjectOwner")],
            can_write: true,
            is_master_admin: false,
        },
    );
    api_keys.insert(
        "ro-key",
        ApiKeyIdentity {
            project_id: Some("proj-1".to_string()),
            key_id: None,
            key_name: "RO Key".to_string(),
            permissions: vec![UserPermission::allow("ProjectMember")],
            can_write: false,
            is_master_admin: false,
        },
    );
    api_keys.insert(
        "bare-key",
        ApiKeyIdentity {
            project_id: Some("proj-1".to_string()),
            key_id: None,
            key_name: "Bare Key".to_string(),
            permissions: Vec::new(),
            can_write: true,
            is_master_admin: false,
        },
    );
    let dns = Arc::new(StaticWebhookDnsResolver::new().with_host(
        "hooks.example.com",
        vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))],
    ));
    let broadcaster = Arc::new(McpEventBroadcaster::new().with_dns_resolver(dns));
    let base = McpState::new(cfg, policy);
    let state = Arc::new(
        McpState::with_components(
            Arc::clone(&base.catalog),
            Arc::clone(&base.oauth),
            policy,
            Arc::new(InMemoryMcpBackend::new()),
            api_keys,
        )
        .with_event_broadcaster(broadcaster),
    );
    (Arc::clone(&state), build_router(state))
}

fn app() -> (Arc<McpState>, Router) {
    app_with(false, WritePolicy::default())
}

fn rpc(method: &str, params: Value) -> String {
    json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string()
}

#[tokio::test]
async fn every_protocol_version_the_sdk_speaks_is_spoken() -> TestResult {
    let (_, app) = app();
    for version in [
        "2024-10-07",
        "2024-11-05",
        "2025-03-26",
        "2025-06-18",
        "2025-11-25",
    ] {
        let reply = call(
            &app,
            Method::POST,
            "/mcp",
            &[
                ("content-type", "application/json"),
                ("accept", "application/json"),
                ("mcp-protocol-version", version),
            ],
            rpc("ping", json!({})),
        )
        .await?;
        assert_eq!(reply.status, StatusCode::OK, "{version}: {}", reply.text);
        assert_eq!(reply.json()["result"], json!({}));
        assert!(reply.headers.get(header::CONTENT_TYPE).is_some());
        // ...and agreed on when a client asks for it.
        let initialize = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": version, "capabilities": {}, "clientInfo": {"name": "c", "version": "1"}
        }});
        let reply = post_rpc(&app, initialize.to_string()).await?;
        assert_eq!(reply.json()["result"]["protocolVersion"], json!(version));
    }
    Ok(())
}

#[tokio::test]
async fn get_and_delete_answer_as_nodes_stateless_handler_does() -> TestResult {
    let (_, app) = app();
    // A browser or probe: the discovery payload (createMCPHandler).
    for accept in [
        None,
        Some("text/html"),
        Some("text/*"),
        Some("application/json"),
    ] {
        let headers: Vec<(&str, &str)> = accept.map(|a| ("accept", a)).into_iter().collect();
        let reply = call(&app, Method::GET, "/mcp", &headers, Body::empty()).await?;
        assert_eq!(reply.status, StatusCode::OK, "{accept:?}");
        assert_eq!(
            reply.json(),
            json!({
                "name": "oneuptime-mcp",
                "status": "running",
                "message": "This is a Model Context Protocol (MCP) server endpoint. Use an MCP client to connect.",
                "protocolVersions": ["2024-10-07", "2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"],
                "latestProtocolVersion": "2025-11-25",
                "oauth": {
                    "protectedResourceMetadata": "https://mcp.oneuptime.test/mcp/.well-known/oauth-protected-resource"
                }
            })
        );
    }
    // A client asking for a standalone stream, in either of two Accept headers.
    let reply = call(
        &app,
        Method::GET,
        "/mcp",
        &[
            ("accept", "application/json"),
            ("accept", "text/event-stream"),
        ],
        Body::empty(),
    )
    .await?;
    assert_eq!(reply.status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(
        reply.json(),
        json!({
            "jsonrpc": "2.0",
            "error": {
                "code": -32000,
                "message": "Method Not Allowed: this server does not offer a standalone SSE stream (stateless mode)."
            },
            "id": null
        })
    );

    // With OAuth off there is nothing to point at.
    let (_, off) = app_with(true, WritePolicy::default());
    let reply = call(&off, Method::GET, "/mcp", &[], Body::empty()).await?;
    assert!(reply.json().get("oauth").is_none());

    // DELETE: 200 and nothing else, whatever session it names - there are none.
    for headers in [vec![], vec![(HEADER_MCP_SESSION_ID, "a-session")]] {
        let reply = call(&app, Method::DELETE, "/mcp", &headers, Body::empty()).await?;
        assert_eq!((reply.status, reply.text.as_str()), (StatusCode::OK, ""));
    }
    Ok(())
}

const JSON: &[(&str, &str)] = &[
    ("content-type", "application/json"),
    ("accept", "application/json"),
];

async fn post_rpc(
    app: &Router,
    body: impl Into<Body>,
) -> Result<Reply, Box<dyn std::error::Error>> {
    call(app, Method::POST, "/mcp", JSON, body).await
}

async fn post_rpc_as(
    app: &Router,
    credential: (&str, &str),
    body: impl Into<Body>,
) -> Result<Reply, Box<dyn std::error::Error>> {
    let mut headers = JSON.to_vec();
    headers.push(credential);
    call(app, Method::POST, "/mcp", &headers, body).await
}

fn deflate(bytes: &[u8]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    use std::io::Write as _;
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(bytes)?;
    Ok(encoder.finish()?)
}

fn gzip(bytes: &[u8]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    use std::io::Write as _;
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(bytes)?;
    Ok(encoder.finish()?)
}

#[tokio::test]
async fn a_request_body_is_refused_as_nodes_body_parser_refuses_it() -> TestResult {
    let (_, app) = app();
    let refused = |reply: &Reply| {
        (
            reply.status,
            reply.json()["error"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
        )
    };
    let with_encoding = |encoding: &'static str| {
        let mut headers = JSON.to_vec();
        headers.push(("content-encoding", encoding));
        headers
    };
    // Gzipped or deflated JSON-RPC is read as the same body sent as it is.
    let ping = rpc("ping", json!({}));
    for (encoding, body) in [
        ("gzip", gzip(ping.as_bytes())?),
        ("Deflate", deflate(ping.as_bytes())?),
    ] {
        let reply = call(&app, Method::POST, "/mcp", &with_encoding(encoding), body).await?;
        assert_eq!(
            (reply.status, reply.json()["result"].clone()),
            (StatusCode::OK, json!({})),
            "{encoding}"
        );
    }
    // Compressed some other way, or not compressed as it says.
    let reply = call(
        &app,
        Method::POST,
        "/mcp",
        &with_encoding("br"),
        ping.clone(),
    )
    .await?;
    assert_eq!(
        refused(&reply),
        (
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            BodyRefusal::EncodingUnsupported.message()
        )
    );
    let reply = call(
        &app,
        Method::POST,
        "/mcp",
        &with_encoding("gzip"),
        "not gzip",
    )
    .await?;
    assert_eq!(
        refused(&reply),
        (StatusCode::BAD_REQUEST, BodyRefusal::NotInflated.message())
    );
    // Too large sent as it is, or once inflated (a zip bomb): over the ordinary 1 MB.
    let too_large = "What was sent is larger than the 1\u{a0}MB OneUptime takes in one request to this address, so this did not finish. Try again with less at once.";
    let big = vec![b' '; DEFAULT_REQUEST_BODY_BYTES + 1];
    let reply = call(
        &app,
        Method::POST,
        "/mcp",
        &with_encoding("gzip"),
        gzip(&big)?,
    )
    .await?;
    assert_eq!(
        refused(&reply),
        (StatusCode::PAYLOAD_TOO_LARGE, too_large.to_string())
    );
    let reply = post_rpc(&app, big).await?;
    assert_eq!(
        refused(&reply),
        (StatusCode::PAYLOAD_TOO_LARGE, too_large.to_string())
    );
    // No JSON, or JSON that is neither an object nor an array (body-parser's strict mode).
    for not_json in ["{\"jsonrpc\":", "1", "\"ping\"", "null"] {
        let reply = post_rpc(&app, not_json).await?;
        assert_eq!(
            refused(&reply),
            (StatusCode::BAD_REQUEST, BodyRefusal::InvalidJson.message()),
            "{not_json}"
        );
    }
    Ok(())
}

/// JSON-RPC holding `count` values: an array of `count - 1` zeros.
fn json_values(count: usize) -> String {
    let zeros = vec!["0"; count - 1];
    format!("[{}]", zeros.join(","))
}

fn refusal_of(reply: &Reply) -> (StatusCode, String) {
    (
        reply.status,
        reply.json()["error"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
    )
}

#[tokio::test]
async fn a_request_body_is_held_to_the_apps_ordinary_limit() -> TestResult {
    let (_, app) = app();
    let too_many = (
        StatusCode::PAYLOAD_TOO_LARGE,
        "The request body holds more than 100,000 JSON values (objects, arrays, strings and numbers), the most OneUptime reads in one request to this address, so this did not finish. Send less in each request.".to_string(),
    );
    // 100,000 values are read (and are too many messages for one batch); one more is refused
    // before it is parsed - sent as it is, gzipped, or labelled as text (counted whatever its
    // label).
    let reply = post_rpc(&app, json_values(100_000)).await?;
    assert_eq!(
        (reply.status, reply.json()["error"]["code"].clone()),
        (StatusCode::BAD_REQUEST, json!(-32600))
    );
    let over = json_values(100_001);
    assert_eq!(refusal_of(&post_rpc(&app, over.clone()).await?), too_many);
    let mut gzipped = JSON.to_vec();
    gzipped.push(("content-encoding", "gzip"));
    let reply = call(&app, Method::POST, "/mcp", &gzipped, gzip(over.as_bytes())?).await?;
    assert_eq!(refusal_of(&reply), too_many);
    let reply = call(
        &app,
        Method::POST,
        "/mcp",
        &[("content-type", "text/plain")],
        over.clone(),
    )
    .await?;
    assert_eq!(refusal_of(&reply), too_many);

    // A body past the limit is refused in Node's words however large it is (axum's own limit,
    // 2 MiB, used to answer it in its own).
    let too_large = (
        StatusCode::PAYLOAD_TOO_LARGE,
        "What was sent is larger than the 1\u{a0}MB OneUptime takes in one request to this address, so this did not finish. Try again with less at once.".to_string(),
    );
    let reply = post_rpc(&app, vec![b' '; 3 * DEFAULT_REQUEST_BODY_BYTES]).await?;
    assert_eq!(refusal_of(&reply), too_large);

    // A body whose client stops sending part-way.
    let cut_off = Body::from_stream(futures::stream::iter([
        Ok(bytes::Bytes::from_static(b"{\"jsonrpc\":")),
        Err(std::io::Error::other("the client went away")),
    ]));
    let reply = post_rpc(&app, cut_off).await?;
    assert_eq!(
        refusal_of(&reply),
        (
            StatusCode::BAD_REQUEST,
            "The request body did not arrive in full, so this did not finish. Send the request again.".to_string()
        )
    );

    // Gzip is what Node's isGzip says it is - `gzip` anywhere in the header, in that case - or
    // what body-parser reads in any case; nothing else is.
    let ping = rpc("ping", json!({}));
    for encoding in ["x-gzip", "gzip, identity", "GZIP"] {
        let mut headers = JSON.to_vec();
        headers.push(("content-encoding", encoding));
        let reply = call(&app, Method::POST, "/mcp", &headers, gzip(ping.as_bytes())?).await?;
        assert_eq!(reply.json()["result"], json!({}), "{encoding}");
    }
    let mut headers = JSON.to_vec();
    headers.push(("content-encoding", "deflate, identity"));
    let reply = call(&app, Method::POST, "/mcp", &headers, ping.clone()).await?;
    assert_eq!(reply.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    Ok(())
}

#[tokio::test]
async fn a_body_is_read_by_its_encoding_and_held_to_its_size() -> TestResult {
    // Bodies are read whole before they are decoded; one longer than the limit is refused
    // without being read further.
    let headers = HeaderMap::new();
    let limit = ou_security::RequestBodyLimit {
        bytes: 4,
        values: 10,
        objects_arrays_and_strings: 10,
    };
    assert_eq!(
        decode_bounded_body(&headers, b"12345", limit, false),
        Err(BodyRefusal::TooLarge { limit: 4 })
    );
    // A deflate body that does not inflate.
    let (_, app) = app();
    let mut deflated = JSON.to_vec();
    deflated.push(("content-encoding", "deflate"));
    let reply = call(&app, Method::POST, "/mcp", &deflated, "not deflate").await?;
    assert_eq!(
        refusal_of(&reply),
        (StatusCode::BAD_REQUEST, BodyRefusal::NotInflated.message())
    );
    Ok(())
}

#[derive(Debug)]
struct AnswersWithAList;

#[async_trait::async_trait]
impl McpToolBackend for AnswersWithAList {
    async fn execute_tool(
        &self,
        _: &McpToolDescriptor,
        _: &serde_json::Map<String, Value>,
        _: &ToolExecutionContext,
    ) -> Result<Value, String> {
        Ok(json!(["a", 1]))
    }
}

/// A result that is no object is text alone (`textToToolResult`): only an object is also
/// `structuredContent`.
#[tokio::test]
async fn a_result_that_is_no_object_is_text_alone() -> TestResult {
    let (state, _) = app();
    let listing = McpState::with_components(
        Arc::clone(&state.catalog),
        Arc::clone(&state.oauth),
        WritePolicy::default(),
        Arc::new(AnswersWithAList),
        Arc::new(InMemoryApiKeyVerifier::new()),
    );
    let reply = post_rpc(
        &build_router(Arc::new(listing)),
        rpc("tools/call", json!({"name": "search_docs"})),
    )
    .await?;
    assert_eq!(
        reply.json()["result"],
        json!({"content": [{"type": "text", "text": "[\"a\",1]"}]})
    );
    Ok(())
}

#[tokio::test]
async fn the_ordinary_limit_is_the_servers_to_set() -> TestResult {
    let (state, _) = app();
    let limited = McpState::with_components(
        Arc::clone(&state.catalog),
        Arc::clone(&state.oauth),
        WritePolicy::default(),
        Arc::new(InMemoryMcpBackend::new()),
        Arc::new(InMemoryApiKeyVerifier::new()),
    )
    .with_request_body_limit(ou_security::RequestBodyLimit {
        bytes: 2048,
        values: 5,
        objects_arrays_and_strings: 5,
    });
    let app = build_router(Arc::new(limited));
    let reply = post_rpc(&app, json_values(6)).await?;
    assert_eq!(
        refusal_of(&reply),
        (
            StatusCode::PAYLOAD_TOO_LARGE,
            "The request body holds more than 5 JSON values (objects, arrays, strings and numbers), the most OneUptime reads in one request to this address, so this did not finish. Send less in each request.".to_string()
        )
    );
    let reply = post_rpc(&app, vec![b' '; 2049]).await?;
    assert_eq!(
        refusal_of(&reply),
        (
            StatusCode::PAYLOAD_TOO_LARGE,
            "What was sent is larger than the 2\u{a0}KB OneUptime takes in one request to this address, so this did not finish. Try again with less at once.".to_string()
        )
    );
    Ok(())
}

#[tokio::test]
async fn answers_go_out_as_the_stateless_sdk_transport_sends_them() -> TestResult {
    let (_, app) = app();
    let with_version = |version: &'static str| {
        let mut headers = JSON.to_vec();
        headers.push(("mcp-protocol-version", version));
        headers
    };
    let ping = |id: u32| json!({"jsonrpc": "2.0", "id": id, "method": "ping"});
    let pong = |id: u32| json!({"jsonrpc": "2.0", "id": id, "result": {}});

    // A dated version newer than any spoken - or between two - is taken; nothing is said of
    // the version, nor of a session, in the answer.
    for version in ["2099-01-01", "2025-04-01"] {
        let reply = call(
            &app,
            Method::POST,
            "/mcp",
            &with_version(version),
            ping(1).to_string(),
        )
        .await?;
        assert_eq!(reply.json(), pong(1), "{version}");
        assert_eq!(
            (
                reply.header(HEADER_MCP_PROTOCOL_VERSION),
                reply.header(HEADER_MCP_SESSION_ID)
            ),
            (None, None)
        );
    }

    // initialize agrees on the version asked for when it is spoken, else on the newest (the
    // SDK's _oninitialize), and opens no session; an unusable header is no reason to refuse it.
    for (asked, agreed) in [
        ("2025-03-26", "2025-03-26"),
        ("2025-04-01", LATEST_PROTOCOL_VERSION),
        ("1999-01-01", LATEST_PROTOCOL_VERSION),
        ("2099-01-01", LATEST_PROTOCOL_VERSION),
    ] {
        let initialize = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": asked, "capabilities": {}, "clientInfo": {"name": "c", "version": "1"}
        }});
        let reply = call(
            &app,
            Method::POST,
            "/mcp",
            &with_version("latest"),
            initialize.to_string(),
        )
        .await?;
        assert_eq!(
            reply.json()["result"]["protocolVersion"],
            json!(agreed),
            "{asked}"
        );
        assert_eq!(reply.header(HEADER_MCP_SESSION_ID), None);
    }

    // ...in a batch of its own too.
    let initialize = json!([{"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "c", "version": "1"}
    }}]);
    let reply = call(
        &app,
        Method::POST,
        "/mcp",
        &with_version("latest"),
        initialize.to_string(),
    )
    .await?;
    assert_eq!(
        reply.json()["result"]["protocolVersion"],
        json!("2025-06-18")
    );

    // A lone answer is itself, even from a batch; several are an array.
    let notification = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
    let reply = post_rpc(&app, json!([notification, ping(1)]).to_string()).await?;
    assert_eq!(reply.json(), pong(1));
    let reply = post_rpc(&app, json!([ping(1), notification, ping(2)]).to_string()).await?;
    assert_eq!(reply.json(), json!([pong(1), pong(2)]));

    // On an event stream, each answer is an event of its own.
    let sse = [
        ("content-type", "application/json"),
        ("accept", "text/event-stream"),
    ];
    let reply = call(
        &app,
        Method::POST,
        "/mcp",
        &sse,
        json!([ping(1), ping(2)]).to_string(),
    )
    .await?;
    assert_eq!(
        reply.text,
        format!(
            "event: message\ndata: {}\n\nevent: message\ndata: {}\n\n",
            pong(1),
            pong(2)
        )
    );
    assert_eq!(
        (
            reply.header("content-type"),
            reply.header("cache-control"),
            reply.header("x-accel-buffering")
        ),
        (
            Some("text/event-stream"),
            Some("no-cache, no-transform"),
            Some("no")
        )
    );
    Ok(())
}

#[tokio::test]
async fn json_rpc_messages_are_read_and_refused_as_the_sdk_transport_reads_them() -> TestResult {
    let (_, app) = app();
    let refusal = |reply: &Reply| {
        let body = reply.json();
        (
            reply.status,
            body["error"]["code"].as_i64(),
            body["error"]["message"].as_str().map(str::to_string),
            body["id"].clone(),
        )
    };
    let invalid_message = (
        StatusCode::BAD_REQUEST,
        Some(JSONRPC_PARSE_ERROR),
        Some("Parse error: Invalid JSON-RPC message".to_string()),
        Value::Null,
    );
    let ping = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"});

    // Messages the SDK's JSONRPCMessageSchema does not take refuse the whole request, alone or
    // beside a good one: each kind is strict, ids are strings or integers, params objects.
    for bad in [
        json!(1),
        json!({"jsonrpc": "1.0", "id": 5, "method": "ping"}),
        json!({"jsonrpc": "2.0", "id": 6}),
        json!({"jsonrpc": "2.0", "id": null, "method": "ping"}),
        json!({"jsonrpc": "2.0", "id": 1.5, "method": "ping"}),
        json!({"jsonrpc": "2.0", "id": true, "method": "ping"}),
        json!({"jsonrpc": "2.0", "id": 1, "method": "ping", "extra": true}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized", "extra": true}),
        json!({"jsonrpc": "2.0", "method": 5}),
        json!({"jsonrpc": "2.0", "id": 1, "method": "ping", "params": []}),
        json!({"jsonrpc": "2.0", "id": 1, "method": "ping", "params": {"_meta": 1}}),
        json!({"jsonrpc": "2.0", "id": 1, "method": "ping", "params": {"_meta": {"progressToken": true}}}),
        json!({"jsonrpc": "2.0", "id": 1, "method": "ping", "params": {"_meta": {"io.modelcontextprotocol/related-task": {}}}}),
        json!({"jsonrpc": "2.0", "id": 1, "result": []}),
        json!({"jsonrpc": "2.0", "result": {}}),
        json!({"jsonrpc": "2.0", "id": 1, "result": {}, "error": {"code": 1, "message": "x"}}),
        json!({"jsonrpc": "2.0", "error": {"code": 1.5, "message": "x"}}),
        json!({"jsonrpc": "2.0", "error": {"code": 1}}),
    ] {
        // (A lone scalar never gets this far: the body parser refuses it.)
        let alone = Some(bad.clone()).filter(Value::is_object);
        for body in alone
            .into_iter()
            .chain([json!([ping.clone(), bad.clone()])])
        {
            let reply = post_rpc(&app, body.to_string()).await?;
            assert_eq!(refusal(&reply), invalid_message, "{body}");
        }
    }

    // Notifications, and a client's answers, are taken and answered with nothing: a request
    // holding only those (or nothing at all) is a 202.
    for nothing_to_answer in [
        json!([]),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!([
            {"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 1}},
            {"jsonrpc": "2.0", "id": "a", "result": {"_meta": {"progressToken": 7, "io.modelcontextprotocol/related-task": {"taskId": "t"}}}},
            {"jsonrpc": "2.0", "error": {"code": -1, "message": "no"}},
            {"jsonrpc": "2.0", "id": 2, "error": {"code": -1, "message": "no", "data": {}}}
        ]),
    ] {
        let reply = post_rpc(&app, nothing_to_answer.to_string()).await?;
        assert_eq!(
            (reply.status, reply.text.as_str()),
            (StatusCode::ACCEPTED, ""),
            "{nothing_to_answer}"
        );
    }
    let mixed = json!([{"jsonrpc": "2.0", "method": "notifications/initialized"}, ping.clone()]);
    let reply = post_rpc(&app, mixed.to_string()).await?;
    assert_eq!(
        reply.json(),
        json!({"jsonrpc": "2.0", "id": 1, "result": {}})
    );

    // At most 100 messages a batch, counted before they are read.
    let reply = post_rpc(
        &app,
        Value::Array(vec![json!(1); MAX_JSONRPC_BATCH_SIZE + 1]).to_string(),
    )
    .await?;
    assert_eq!(
        refusal(&reply),
        (
            StatusCode::BAD_REQUEST,
            Some(JSONRPC_INVALID_REQUEST),
            Some("Invalid Request: Batch must not exceed 100 messages".to_string()),
            Value::Null
        )
    );

    // What they call is not looked up either, so nobody is asked to sign in for it.
    let call_tool = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "list_incidents"}});
    let calls = |count: usize| Value::Array(vec![call_tool.clone(); count]).to_string();
    let reply = post_rpc(&app, calls(MAX_JSONRPC_BATCH_SIZE)).await?;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    let reply = post_rpc(&app, calls(5_000)).await?;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.text);

    // An initialize request (as InitializeRequestSchema tells one) goes alone.
    let initialize = json!({"jsonrpc": "2.0", "id": 9, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "c", "version": "1"}
    }});
    let reply = post_rpc(&app, json!([initialize, ping]).to_string()).await?;
    assert_eq!(
        refusal(&reply),
        (
            StatusCode::BAD_REQUEST,
            Some(JSONRPC_INVALID_REQUEST),
            Some("Invalid Request: Only one initialization request is allowed".to_string()),
            Value::Null
        )
    );

    // A method nobody handles, as the SDK's Protocol answers it.
    let reply = post_rpc(&app, rpc("no/such/method", json!({}))).await?;
    assert_eq!(
        reply.json()["error"],
        json!({"code": JSONRPC_METHOD_NOT_FOUND, "message": "Method not found"})
    );
    Ok(())
}

const MIB: usize = 1024 * 1024;

fn list_tools(id: usize) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "tools/list"})
}

/// The error that a request of a batch is told when it was not run.
fn not_run(why: &str) -> Value {
    json!({ "code": -32000, "message": why })
}

/// A batch may ask for the same long list a hundred times. Its requests are answered until the
/// answers come to what one batch may hold, and each that is left is told so under its own ID. A
/// caller whom OneUptime knows gets more, and a lone request is answered whole.
#[tokio::test]
async fn the_answers_to_one_batch_are_held_to_a_size() -> TestResult {
    let (state, app) = app();
    let uri = "/mcp?toolsets=all";
    let lone = call(&app, Method::POST, uri, JSON, list_tools(0).to_string()).await?;
    let all: Vec<Value> = state
        .catalog
        .list_tools(Some(&["all"]), WritePolicy::default())
        .into_iter()
        .map(McpToolDescriptor::to_mcp_wire_json)
        .collect();
    let whole = json!({ "tools": all });
    assert_eq!(lone.json()["result"], whole);

    let batch = Value::Array((0..100).map(list_tools).collect()).to_string();
    let told = not_run("The answers to this batch are too large to send together, so this request was not run. Send it again in a smaller batch.");
    for (credential, most) in [
        (None, 2 * MIB),
        (Some(("x-api-key", "nobodys-key")), 2 * MIB),
        (Some(("x-api-key", "rw-key")), 16 * MIB),
    ] {
        let headers: Vec<_> = JSON.iter().copied().chain(credential).collect();
        let reply = call(&app, Method::POST, uri, &headers, batch.clone()).await?;
        assert_eq!(reply.status, StatusCode::OK);
        // The answer with which there are too many is sent as well.
        let length = reply.text.len();
        assert!(length < most + 2 * lone.text.len(), "{length} bytes");
        let Value::Array(answers) = reply.json() else {
            return Err(reply.text.into());
        };
        assert_eq!(answers.len(), 100);
        let run = most / lone.text.len() + 1;
        for (id, answer) in answers.iter().enumerate() {
            assert_eq!(answer["id"], json!(id));
            match id < run {
                true => assert_eq!(answer["result"], whole, "{id}"),
                false => assert_eq!(answer["error"], told, "{id}"),
            }
        }
    }
    Ok(())
}

/// The answers to a batch stay in the server's memory until the client has read them, so they
/// count towards what the answers to all requests share: when others hold that, what is left of
/// the batch is not run.
#[tokio::test]
async fn the_answers_to_a_batch_are_not_held_while_others_hold_the_memory() -> TestResult {
    let (_, app) = app();
    // Two requests hold all there is, until the test is done with them.
    let gates = [Arc::new(Barrier::new(3)), Arc::new(Barrier::new(3))];
    let hold = {
        let gates = gates.clone();
        move || async move {
            let is_held = answer_memory::hold(1_028 * MIB).is_ok();
            for gate in &gates {
                gate.wait().await;
            }
            is_held.to_string()
        }
    };
    let app = app
        .route("/hold", get(hold))
        .layer(from_fn(work_to_the_end));
    let batch = Value::Array((0..20).map(list_tools).collect()).to_string();
    let headers: Vec<_> = JSON
        .iter()
        .copied()
        .chain([("x-api-key", "rw-key")])
        .collect();
    let ask = || {
        call(
            &app,
            Method::POST,
            "/mcp?toolsets=all",
            &headers,
            batch.clone(),
        )
    };

    let holders: Vec<_> = (0..2)
        .map(|_| {
            let app = app.clone();
            let hold = Request::get("/hold").body(Body::empty());
            tokio::spawn(async move { Ok::<_, axum::http::Error>(app.oneshot(hold?).await) })
        })
        .collect();
    gates[0].wait().await;
    let reply = ask().await?;
    let length = reply.text.len();
    assert!((4 * MIB..5 * MIB).contains(&length), "{length} bytes");
    let last = reply.json()[19].clone();
    assert_eq!(last["id"], json!(19));
    assert_eq!(last["error"], not_run("OneUptime is answering many large requests right now, so this request was not run. Send it again in a moment."));
    gates[1].wait().await;
    for holder in holders {
        let Ok(held) = holder.await??;
        let held = held.into_body().collect().await?.to_bytes();
        assert_eq!(held, "true");
    }

    let reply = ask().await?;
    assert!(reply.json()[19]["result"].is_object());
    Ok(())
}

/// What a request holds while it is answered is its message, once, and the text of its answers.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_request_is_answered_in_little_memory() -> TestResult {
    let (_, app) = app();
    // A call of a tool that anybody may call, with arguments that it does not have.
    let many: Vec<Value> = (0..30_000).map(|_| json!({ "a": 1 })).collect();
    let arguments = json!({ "name": "oneuptime_help", "arguments": { "many": many } });
    let lists = Value::Array((0..100).map(list_tools).collect());
    for (body, most_kb) in [
        (rpc("tools/call", arguments), 40_000),
        (lists.to_string(), 40_000),
    ] {
        ou_testkit::forget_most_memory()?;
        let before = ou_testkit::most_memory_kb()?;
        let reply = call(&app, Method::POST, "/mcp?toolsets=all", JSON, body).await?;
        let took = ou_testkit::most_memory_kb()? - before;
        assert_eq!(reply.status, StatusCode::OK);
        assert!(took < most_kb, "{took} kB");
    }
    Ok(())
}

/// Node's server offers tools alone (`createMCPServerInstance`): every other method is one the
/// SDK's `Protocol` has no handler for.
#[tokio::test]
async fn only_tools_are_offered_as_nodes_server_offers_them() -> TestResult {
    let (state, app) = app();
    let initialize = json!({
        "protocolVersion": "2025-06-18",
        "capabilities": {},
        "clientInfo": {"name": "client", "version": "1"}
    });
    let reply = post_rpc(&app, rpc("initialize", initialize.clone())).await?;
    assert_eq!(
        reply.json()["result"],
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "oneuptime-mcp", "version": "1.0.0"}
        })
    );
    // The release's version, when it has one (`MCP_SERVER_VERSION`).
    assert_eq!(mcp_server_version(Some("18.8.0")), "18.8.0");
    assert_eq!(mcp_server_version(Some("unknown")), "1.0.0");
    assert_eq!(mcp_server_version(Some("")), "1.0.0");
    let versioned = McpState::with_components(
        Arc::clone(&state.catalog),
        Arc::clone(&state.oauth),
        WritePolicy::default(),
        Arc::new(InMemoryMcpBackend::new()),
        Arc::new(InMemoryApiKeyVerifier::new()),
    )
    .with_app_version(Some("18.8.0"));
    let reply = post_rpc(
        &build_router(Arc::new(versioned)),
        rpc("initialize", initialize),
    )
    .await?;
    assert_eq!(
        reply.json()["result"]["serverInfo"],
        json!({"name": MCP_SERVER_NAME, "version": "18.8.0"})
    );

    for method in [
        "resources/list",
        "resources/read",
        "resources/templates/list",
        "prompts/list",
        "prompts/get",
        "completion/complete",
        "logging/setLevel",
        "tasks/list",
    ] {
        let reply = post_rpc(&app, rpc(method, json!({}))).await?;
        assert_eq!(
            reply.json()["error"],
            json!({"code": JSONRPC_METHOD_NOT_FOUND, "message": "Method not found"}),
            "{method}"
        );
    }
    Ok(())
}

/// One zod issue as `JSON.stringify(issues, null, 2)` writes it in a list.
fn zod_type_issue(expected: &str, path: &[&str], received: &str) -> String {
    let path: Vec<String> = path
        .iter()
        .map(|segment| match segment.parse::<usize>() {
            Ok(index) => format!("\n      {index}"),
            Err(_) => format!("\n      \"{segment}\""),
        })
        .collect();
    format!(
        "\n  {{\n    \"expected\": \"{expected}\",\n    \"code\": \"invalid_type\",\n    \"path\": [{}\n    ],\n    \"message\": \"Invalid input: expected {expected}, received {received}\"\n  }}",
        path.join(",")
    )
}

/// Params that do not fit the SDK's schema for their method are refused as the SDK refuses them:
/// `-32603` with zod's issue list, the first hundred issues in the schema's order. What is pinned
/// here is what the SDK (1.32.1, zod 4) answers to the same requests.
#[tokio::test]
async fn params_are_read_by_the_sdks_schemas_and_refused_in_zods_words() -> TestResult {
    let (_, app) = app();
    let client = json!({"name": "c", "version": "1"});
    let refused = |params: Value, method: &'static str| {
        let app = app.clone();
        async move {
            let reply = post_rpc(&app, rpc(method, params)).await?;
            let error = reply.json()["error"].clone();
            assert_eq!(error["code"], json!(-32603), "{}", reply.text);
            Ok::<String, Box<dyn std::error::Error>>(
                error["message"].as_str().unwrap_or_default().to_string(),
            )
        }
    };
    let list = |issues: &[String]| format!("[{}\n]", issues.join(","));

    // An initialize with no params, and one with every member missing.
    let reply = post_rpc(
        &app,
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}).to_string(),
    )
    .await?;
    assert_eq!(
        reply.json()["error"]["message"],
        json!(list(&[zod_type_issue("object", &["params"], "undefined")]))
    );
    assert_eq!(
        refused(json!({}), "initialize").await?,
        list(&[
            zod_type_issue("string", &["params", "protocolVersion"], "undefined"),
            zod_type_issue("object", &["params", "capabilities"], "undefined"),
            zod_type_issue("object", &["params", "clientInfo"], "undefined"),
        ])
    );
    assert_eq!(
        refused(
            json!({"protocolVersion": "v", "capabilities": null, "clientInfo": []}),
            "initialize"
        )
        .await?,
        list(&[
            zod_type_issue("object", &["params", "capabilities"], "null"),
            zod_type_issue("object", &["params", "clientInfo"], "array"),
        ])
    );
    // Capabilities, each read by its own schema: an intersection says both sides' issues, an
    // object capability is any object (or array), an icon's theme is one of two.
    let capabilities = json!({
        "experimental": 5,
        "extensions": {"a": 5, "b": []},
        "elicitation": {"form": [], "url": 5},
        "roots": {"listChanged": "yes"},
        "tasks": {"requests": {"sampling": {"createMessage": 5}}},
    });
    let custom = |path: &[&str]| {
        let path: Vec<String> = path.iter().map(|p| format!("\n      \"{p}\"")).collect();
        format!(
            "\n  {{\n    \"code\": \"custom\",\n    \"path\": [{}\n    ],\n    \"message\": \"Invalid input\"\n  }}",
            path.join(",")
        )
    };
    let theme = "\n  {\n    \"code\": \"invalid_value\",\n    \"values\": [\n      \"light\",\n      \"dark\"\n    ],\n    \"path\": [\n      \"params\",\n      \"clientInfo\",\n      \"icons\",\n      0,\n      \"theme\"\n    ],\n    \"message\": \"Invalid option: expected one of \\\"light\\\"|\\\"dark\\\"\"\n  }".to_string();
    let message = refused(
        json!({
            "protocolVersion": "v",
            "capabilities": capabilities,
            "clientInfo": {"name": "c", "version": "1", "icons": [{"src": 5, "sizes": [1], "theme": "x"}]},
        }),
        "initialize",
    )
    .await?;
    assert_eq!(
        message,
        list(&[
            zod_type_issue(
                "record",
                &["params", "capabilities", "experimental"],
                "number"
            ),
            zod_type_issue(
                "object",
                &["params", "capabilities", "elicitation", "form"],
                "array"
            ),
            zod_type_issue(
                "record",
                &["params", "capabilities", "elicitation", "form"],
                "array"
            ),
            custom(&["params", "capabilities", "elicitation", "url"]),
            zod_type_issue(
                "boolean",
                &["params", "capabilities", "roots", "listChanged"],
                "string"
            ),
            custom(&[
                "params",
                "capabilities",
                "tasks",
                "requests",
                "sampling",
                "createMessage"
            ]),
            custom(&["params", "capabilities", "extensions", "a"]),
            zod_type_issue(
                "string",
                &["params", "clientInfo", "icons", "0", "src"],
                "number"
            ),
            zod_type_issue(
                "string",
                &["params", "clientInfo", "icons", "0", "sizes", "0"],
                "number"
            ),
            theme,
        ])
    );
    let reply = post_rpc(
        &app,
        rpc(
            "initialize",
            json!({"protocolVersion": "v", "capabilities": {"elicitation": 5}, "clientInfo": client}),
        ),
    )
    .await?;
    assert_eq!(
        reply.json()["error"]["message"],
        json!(list(&[
            zod_type_issue(
                "object",
                &["params", "capabilities", "elicitation"],
                "number"
            ),
            zod_type_issue(
                "record",
                &["params", "capabilities", "elicitation"],
                "number"
            ),
        ]))
    );

    // A tool call's name and arguments, and a list's cursor.
    let reply = post_rpc(
        &app,
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call"}).to_string(),
    )
    .await?;
    assert_eq!(
        reply.json()["error"]["message"],
        json!(list(&[zod_type_issue("object", &["params"], "undefined")]))
    );
    assert_eq!(
        refused(
            json!({"name": 5, "arguments": [1], "task": {"ttl": "x"}}),
            "tools/call"
        )
        .await?,
        list(&[
            zod_type_issue("number", &["params", "task", "ttl"], "string"),
            zod_type_issue("string", &["params", "name"], "number"),
            zod_type_issue("record", &["params", "arguments"], "array"),
        ])
    );
    assert_eq!(
        refused(json!({"cursor": null}), "tools/list").await?,
        list(&[zod_type_issue("string", &["params", "cursor"], "null")])
    );

    // The other types zod names, an icon list that is none, and an icon theme that is one.
    assert_eq!(
        refused(
            json!({"protocolVersion": true, "capabilities": {}, "clientInfo": {"name": {}, "version": "1", "icons": 5}}),
            "initialize"
        )
        .await?,
        list(&[
            zod_type_issue("string", &["params", "protocolVersion"], "boolean"),
            zod_type_issue("string", &["params", "clientInfo", "name"], "object"),
            zod_type_issue("array", &["params", "clientInfo", "icons"], "number"),
        ])
    );
    let reply = post_rpc(
        &app,
        rpc(
            "initialize",
            json!({"protocolVersion": "v", "capabilities": {"experimental": {"x": []}}, "clientInfo": {"name": "c", "version": "1", "icons": [{"src": "s", "theme": "light"}]}}),
        ),
    )
    .await?;
    assert_eq!(
        reply.json()["result"]["protocolVersion"],
        json!(LATEST_PROTOCOL_VERSION)
    );

    // Of very many issues, the first hundred.
    let icons = vec![1; 50_000];
    let message = refused(
        json!({"protocolVersion": "v", "capabilities": {}, "clientInfo": {"name": "c", "version": "1", "icons": icons}}),
        "initialize",
    )
    .await?;
    let of_icon = |at: usize| {
        let path = ["params", "clientInfo", "icons", &at.to_string()];
        zod_type_issue("object", &path, "number")
    };
    assert_eq!(message, list(&(0..100).map(of_icon).collect::<Vec<_>>()));

    // A request asking for a task, which the server does not offer, before its params are read.
    for (method, params) in [
        ("tools/call", json!({"task": {}})),
        ("ping", json!({"task": {"ttl": 5}})),
    ] {
        let reply = post_rpc(&app, rpc(method, params)).await?;
        assert_eq!(
            reply.json()["error"],
            json!({
                "code": -32603,
                "message": format!("Server does not support task creation (required for {method})")
            })
        );
    }
    // A task that is not one is no request for one: read with the rest of the params.
    let reply = post_rpc(&app, rpc("ping", json!({"task": 5}))).await?;
    assert_eq!(reply.json()["result"], json!({}));
    let reply = post_rpc(&app, rpc("tools/list", json!({"cursor": "c"}))).await?;
    assert!(reply.json()["result"]["tools"].is_array());
    Ok(())
}

#[tokio::test]
async fn an_sse_client_gets_its_answer_as_one_event() -> TestResult {
    let (_, app) = app();
    let reply = call(
        &app,
        Method::POST,
        "/mcp",
        &[
            ("content-type", "application/json"),
            ("accept", "application/json, text/event-stream"),
        ],
        rpc("ping", json!({})),
    )
    .await?;
    assert_eq!(reply.header("content-type"), Some("text/event-stream"));
    assert_eq!(
        reply.text,
        "event: message\ndata: {\"id\":1,\"jsonrpc\":\"2.0\",\"result\":{}}\n\n"
    );
    Ok(())
}

#[tokio::test]
async fn tools_are_gated_listed_and_called_with_the_credential_given() -> TestResult {
    let (state, app) = app();
    // Write tools need an identity like read tools do; a tool the request may not call needs
    // none, and is refused by name when called (getToolAccess).
    let reply = post_rpc(
        &app,
        rpc(
            "tools/call",
            json!({"name": "create_incident", "arguments": {}}),
        ),
    )
    .await?;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        reply.json()["error_description"],
        "Authentication is required for this tool. Sign in with OneUptime, or send a OneUptime API key in the x-api-key header."
    );
    for (uri, name) in [
        ("/mcp", "no_such_tool"),
        ("/mcp?toolsets=incidents", "list_monitors"),
    ] {
        let body = rpc("tools/call", json!({"name": name, "arguments": {}}));
        let reply = call(&app, Method::POST, uri, JSON, body).await?;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(
            reply.json()["error"]["code"],
            json!(JSONRPC_METHOD_NOT_FOUND)
        );
    }

    // Who asks does not change the list (handleListTools).
    let names = |reply: &Reply| -> BTreeSet<String> {
        reply.json()["result"]["tools"]
            .as_array()
            .map(|t| {
                t.iter()
                    .filter_map(|t| t["name"].as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };
    let ro =
        names(&post_rpc_as(&app, ("x-api-key", "ro-key"), rpc("tools/list", json!({}))).await?);
    let rw =
        names(&post_rpc_as(&app, ("x-api-key", "rw-key"), rpc("tools/list", json!({}))).await?);
    assert_eq!(ro, rw);
    assert!(rw.contains("create_incident") && rw.contains("list_incidents"));
    // Each tool is listed with its title beside its annotations' (getListedToolAnnotations).
    let reply = post_rpc(&app, rpc("tools/list", json!({}))).await?;
    let listed = reply.json()["result"]["tools"][0].clone();
    assert_eq!(listed["title"], listed["annotations"]["title"]);
    assert!(listed["title"].as_str().is_some_and(|t| !t.is_empty()));

    // A verified key calls a tool in its project, and the call is audited under the key's name.
    // The result is its JSON as text and as structuredContent, and says nothing of an error.
    let reply = post_rpc_as(
        &app,
        ("x-api-key", "rw-key"),
        rpc(
            "tools/call",
            json!({"name": "list_incidents", "arguments": {}}),
        ),
    )
    .await?;
    let result = reply.json()["result"].clone();
    assert!(result.get("isError").is_none(), "{}", reply.text);
    let text = result["content"][0]["text"].as_str().unwrap_or_default();
    assert_eq!(
        serde_json::from_str::<Value>(text)?,
        result["structuredContent"]
    );
    let audit = state.audit_entries();
    let entry = audit.last().ok_or("audited")?;
    assert_eq!(
        (
            entry.tool_name.as_str(),
            entry.project_id.as_deref(),
            entry.mcp_client_name.as_deref()
        ),
        ("list_incidents", Some("proj-1"), Some("RW Key"))
    );
    Ok(())
}

/// A few tools need no credential, so anybody may call them, a hundred at a time. A server
/// remembers the last thousand calls of all, and of each who called which tool: nothing of
/// what the caller wrote.
#[tokio::test]
async fn calls_without_a_credential_are_remembered_only_up_to_the_last_thousand() -> TestResult {
    let (state, app) = app();
    let call = |tool: &str, written: &str| {
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
            "name": tool,
            "arguments": {"resource": written},
            "_meta": {"clientInfo": {"name": written, "version": written}}
        }})
    };
    let describe = vec![call("oneuptime_describe_resource", "no-such-thing"); 100];
    for _ in 0..11 {
        let reply = post_rpc(&app, Value::Array(describe.clone()).to_string()).await?;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text);
        assert_eq!(reply.json().as_array().map(Vec::len), Some(100));
    }
    assert_eq!(state.audit_entries().len(), 1_000);

    // The last are the ones it keeps, whoever makes them.
    let long = "written-by-the-caller".repeat(1_000);
    let reply = post_rpc(&app, call("oneuptime_list_resources", &long).to_string()).await?;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text);
    let kept = state.audit_entries();
    assert_eq!(kept.len(), 1_000);
    let last = kept.last().ok_or("the last call")?;
    assert_eq!(last.tool_name, "oneuptime_list_resources");
    assert!(!format!("{kept:?}").contains("written-by-the-caller"));
    Ok(())
}

/// A tool call that fails is answered in-band, as Node's `buildErrorResult` answers it, so the
/// agent can read why; a call naming a tool the request may not call is a protocol error.
#[tokio::test]
async fn a_tool_call_is_refused_in_nodes_words_and_shapes() -> TestResult {
    let (_, open) = app_with(true, WritePolicy::default());
    let error_result = |reply: &Reply| {
        let result = reply.json()["result"].clone();
        let text = result["content"][0]["text"].as_str().unwrap_or_default();
        let parsed = serde_json::from_str::<Value>(text).unwrap_or(Value::Null);
        assert_eq!(parsed, result["structuredContent"], "{}", reply.text);
        assert_eq!(result["isError"], json!(true), "{}", reply.text);
        result["structuredContent"].clone()
    };
    let check_schema =
        "Check the tool's input schema for required parameters. Use 'oneuptime_help' for guidance.";

    // With OAuth off nobody is challenged: a call with no credential is told it needs one.
    let reply = post_rpc(&open, rpc("tools/call", json!({"name": "list_incidents"}))).await?;
    assert_eq!(
        error_result(&reply),
        json!({
            "success": false,
            "tool": "list_incidents",
            "error": "API key is required. Please provide the x-api-key header in your MCP server configuration. Use 'oneuptime_help' to learn more.",
            "suggestion": check_schema,
        })
    );
    let reply = post_rpc(
        &open,
        rpc("tools/call", json!({"name": "oneuptime_whoami"})),
    )
    .await?;
    assert_eq!(
        error_result(&reply)["error"],
        "API key is required. Please provide the x-api-key header in your MCP server configuration."
    );

    // What the tool itself refuses, with the default suggestion - or, for a write OneUptime
    // asks a person about, the suggestion never to retry it.
    let reply = post_rpc_as(
        &open,
        ("x-api-key", "rw-key"),
        rpc(
            "tools/call",
            json!({"name": "get_incident", "arguments": {}}),
        ),
    )
    .await?;
    assert_eq!(
        error_result(&reply),
        json!({"success": false, "tool": "get_incident", "error": "ID is required for read operation", "suggestion": check_schema})
    );
    let reply = post_rpc_as(
        &open,
        ("x-api-key", "rw-key"),
        rpc(
            "tools/call",
            json!({"name": "create_residency_rule", "arguments": {"data": {"name": "EU"}}}),
        ),
    )
    .await?;
    let refused = error_result(&reply);
    assert!(refused["error"]
        .as_str()
        .is_some_and(|e| e.starts_with(ASKS_IN_EVERY_MODE_REFUSAL_PREFIX)));
    assert_eq!(refused["suggestion"], ASKS_IN_EVERY_MODE_SUGGESTION);

    // A tool the server's write policy took off, in its words.
    for (policy, tool, words) in [
        (
            WritePolicy { read_only: true, allow_destructive: true },
            "create_incident",
            "This OneUptime server's MCP tools only read (its operator set MCP_READ_ONLY), and this tool makes changes, so it is turned off here. Make the change in OneUptime itself, or ask whoever runs this server.",
        ),
        (
            WritePolicy { read_only: false, allow_destructive: false },
            "delete_incident",
            "This OneUptime server's MCP tools do not delete anything (its operator set MCP_ALLOW_DESTRUCTIVE to false), and this tool deletes, so it is turned off here. Make the change in OneUptime itself, or ask whoever runs this server.",
        ),
    ] {
        let (_, app) = app_with(false, policy);
        let reply = post_rpc_as(
            &app,
            ("x-api-key", "rw-key"),
            rpc("tools/call", json!({"name": tool, "arguments": {}})),
        )
        .await?;
        assert_eq!(
            error_result(&reply),
            json!({
                "success": false,
                "tool": tool,
                "error": words,
                "suggestion": "Do not retry this tool: it is turned off on this server. The tools it lists still work.",
            })
        );
    }

    // A name that is no tool, with the closest the request may call; and one outside the
    // toolsets the request named.
    let reply = post_rpc(&open, rpc("tools/call", json!({"name": "list_incident"}))).await?;
    assert_eq!(
        reply.json()["error"],
        json!({
            "code": JSONRPC_METHOD_NOT_FOUND,
            "message": "MCP error -32601: Unknown tool: list_incident. Did you mean: list_incidents, list_incident_alerts, list_incident_states, list_incident_severities, list_incident_public_notes? Use 'oneuptime_list_resources' or 'oneuptime_help' to see available tools."
        })
    );
    // None is close to a name that is far longer than any, which is not compared with them.
    let long = format!("list_incidents{}", "_".repeat(20_000));
    for name in ["zzzz", &long] {
        let reply = post_rpc(&open, rpc("tools/call", json!({ "name": name }))).await?;
        assert_eq!(
            reply.json()["error"],
            json!({
                "code": JSONRPC_METHOD_NOT_FOUND,
                "message": format!("MCP error -32601: Unknown tool: {name}. Use 'oneuptime_list_resources' or 'oneuptime_help' to see available tools.")
            })
        );
    }
    for (tool, words) in [
        ("get_alert", "Connect with ?toolsets=alerts (or use ?toolsets=all) to enable it."),
        ("list_status_pages", "Connect with ?toolsets=status-pages (available in: status-pages, setup, core, or use ?toolsets=all) to enable it."),
        ("list_required_tags", "Connect with ?toolsets=cloud-costs (or use ?toolsets=all) to enable it."),
    ] {
        let reply = call(
            &open,
            Method::POST,
            "/mcp?toolsets=monitors",
            JSON,
            rpc("tools/call", json!({"name": tool})),
        )
        .await?;
        assert_eq!(
            reply.json()["error"]["message"],
            format!("MCP error -32601: Tool '{tool}' is not enabled in the requested toolsets. {words}")
        );
    }
    Ok(())
}

#[tokio::test]
async fn an_unknown_toolset_is_refused_naming_it() -> TestResult {
    let (_, app) = app();
    let available = json!(AVAILABLE_TOOLSETS);
    let message = format!(
        "Unknown MCP toolset(s): nope, other. Valid toolsets are: {}.",
        AVAILABLE_TOOLSETS.join(", ")
    );
    // Every unknown name, lowercased, once; read from each value the parameter is given.
    let query = "toolsets=NOPE,%20incidents&toolsets=other,nope";
    let reply = call(
        &app,
        Method::POST,
        &format!("/mcp?{query}"),
        JSON,
        rpc("ping", json!({})),
    )
    .await?;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        reply.json(),
        json!({
            "jsonrpc": "2.0",
            "error": {
                "code": -32602,
                "message": message,
                "data": {"invalidToolsets": ["nope", "other"], "availableToolsets": available}
            },
            "id": null
        })
    );
    let reply = call(
        &app,
        Method::GET,
        &format!("/mcp/tools?{query}"),
        &[],
        Body::empty(),
    )
    .await?;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        reply.json(),
        json!({"error": message, "invalidToolsets": ["nope", "other"], "availableToolsets": available})
    );

    // The tools a request is offered, and the toolsets that chose them.
    let reply = call(
        &app,
        Method::GET,
        "/mcp/tools?toolsets[]=AI&toolsets=intelligence",
        &[],
        Body::empty(),
    )
    .await?;
    let body = reply.json();
    assert_eq!(body["activeToolsets"], json!(["closed-loop", "sre"]));
    assert_eq!(body["availableToolsets"], available);
    let tools = body["tools"].as_array().ok_or("tools")?;
    assert_eq!(body["count"], json!(tools.len()));
    assert!(tools
        .iter()
        .all(|t| t.as_object().is_some_and(|t| t.len() == 2) && t["name"].is_string()));
    let reply = call(&app, Method::GET, "/mcp/tools", &[], Body::empty()).await?;
    assert_eq!(reply.json()["activeToolsets"], json!(["core"]));
    // The query is read as Express reads it (qs): indices make an array, whose strings are
    // read and whose objects are not; an object is no toolsets at all.
    for (query, active) in [
        (
            "toolsets[1]=monitors&toolsets[0]=alerts",
            json!(["alerts", "monitors"]),
        ),
        (
            "toolsets[0][x]=alerts&toolsets[1]=monitors",
            json!(["monitors"]),
        ),
        ("toolsets[x]=alerts", json!(["core"])),
    ] {
        let reply = call(
            &app,
            Method::GET,
            &format!("/mcp/tools?{query}"),
            &[],
            Body::empty(),
        )
        .await?;
        assert_eq!(reply.json()["activeToolsets"], active, "{query}");
    }

    let reply = call(&app, Method::GET, "/mcp/health", &[], Body::empty()).await?;
    let health = reply.json();
    assert!(health["tools"].as_u64().is_some_and(|n| n > 200));
    assert_eq!(
        health,
        json!({
            "status": "healthy",
            "service": "oneuptime-mcp",
            "mode": "stateless",
            "tools": health["tools"],
            "activeSessions": 0,
            "protocolVersions": SUPPORTED_PROTOCOL_VERSIONS,
            "latestProtocolVersion": LATEST_PROTOCOL_VERSION,
            "oauth": {
                "protectedResourceMetadata": "https://mcp.oneuptime.test/mcp/.well-known/oauth-protected-resource"
            }
        })
    );
    let (_, closed) = app_with(true, WritePolicy::default());
    let reply = call(&closed, Method::GET, "/mcp/health", &[], Body::empty()).await?;
    assert!(reply.json().get("oauth").is_none());
    // A policy that turns tools off counts fewer.
    let (_, read_only) = app_with(
        false,
        WritePolicy {
            read_only: true,
            allow_destructive: true,
        },
    );
    let reply = call(&read_only, Method::GET, "/mcp/health", &[], Body::empty()).await?;
    assert!(reply.json()["tools"].as_u64() < health["tools"].as_u64());
    Ok(())
}

const UNKNOWN_TOKEN: &str = "Bearer oumcp_at_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

// The events and webhook routes below are this port's in-memory stand-in for Node's
// McpEventsRouteHandler (database-backed subscriptions, event filters, input validation); what
// they share with Node - who may call them, and with what - is pinned, the rest is their own.

#[tokio::test]
async fn the_event_stream_replays_a_projects_own_events_to_its_own_credential() -> TestResult {
    let (state, app) = app();
    let events_err = |headers: Vec<(&'static str, &'static str)>| {
        let app = app.clone();
        async move { call(&app, Method::GET, "/mcp/events", &headers, Body::empty()).await }
    };
    // No identity, or one that does not check out.
    let reply = events_err(vec![]).await?;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    assert!(reply.json()["error_description"]
        .as_str()
        .is_some_and(|s| s.contains("Authentication is required for MCP events and webhooks")));
    let reply = events_err(vec![("authorization", UNKNOWN_TOKEN)]).await?;
    assert_eq!(
        reply.json()["error_description"],
        "The access token is invalid, expired or has been revoked."
    );

    // Live SSE stream delivers only proj-1's matching events (and replays after Last-Event-ID).
    let make_event = |id: &str, project_id: &str, summary: &str| McpClosedLoopEvent {
        event_id: id.to_string(),
        event_type: McpClosedLoopEventType::FixVerified,
        timestamp: chrono::Utc::now().to_rfc3339(),
        project_id: project_id.to_string(),
        service_id: Some("svc-1".to_string()),
        service_name: None,
        code_repository_id: None,
        repository_full_name: None,
        pull_request_number: Some(12),
        pull_request_url: None,
        severity: Some(McpClosedLoopEventSeverity::Info),
        summary: summary.to_string(),
        details: serde_json::Map::new(),
        deep_link_url: "https://oneuptime.test/ai".to_string(),
        is_private_record: false,
    };
    state
        .publish_closed_loop_event(make_event("ev-1", "proj-1", "first"))
        .await;
    state
        .publish_closed_loop_event(make_event("ev-2", "proj-1", "second"))
        .await;
    state
        .publish_closed_loop_event(make_event("ev-other", "proj-2", "elsewhere"))
        .await;

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/mcp/events")
                .header("x-api-key", "rw-key")
                .header("last-event-id", "ev-1")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("text/event-stream; charset=utf-8")
    );
    let mut body = resp.into_body();
    let chunk = body
        .frame()
        .await
        .ok_or("missing SSE frame")??
        .into_data()
        .map_err(|_| "expected data")?;
    let text = String::from_utf8(chunk.to_vec())?;
    assert!(text.starts_with("retry: 5000\n\n: connected\n\n"));
    assert!(text.contains("id: ev-2\n"));
    assert!(text.contains("event: fix.verified\n"));
    assert!(text.contains("second"));
    assert!(!text.contains("first"));
    assert!(!text.contains("elsewhere"));

    // Live event pushed while connected arrives over the same open SSE stream.
    state
        .publish_closed_loop_event(make_event("ev-3", "proj-1", "live-push"))
        .await;
    let live_chunk = body
        .frame()
        .await
        .ok_or("missing live SSE frame")??
        .into_data()
        .map_err(|_| "expected data")?;
    let live_text = String::from_utf8(live_chunk.to_vec())?;
    assert!(live_text.contains("id: ev-3\n"));
    assert!(live_text.contains("live-push"));
    drop(body);
    Ok(())
}

#[tokio::test]
async fn a_webhook_is_managed_only_by_a_writing_credential_of_its_project() -> TestResult {
    let (_, app) = app();
    let hook = |method: Method,
                uri: &'static str,
                credential: Option<(&'static str, &'static str)>,
                body: Value| {
        let app = app.clone();
        async move {
            let mut headers = vec![("content-type", "application/json")];
            headers.extend(credential);
            call(&app, method, uri, &headers, body.to_string()).await
        }
    };
    let target = json!({"url": "https://hooks.example.com/oneuptime"});

    // Who may not.
    for (credential, status) in [
        (None, StatusCode::UNAUTHORIZED),
        (
            Some(("authorization", UNKNOWN_TOKEN)),
            StatusCode::UNAUTHORIZED,
        ),
        (Some(("x-api-key", "ro-key")), StatusCode::FORBIDDEN),
    ] {
        let reply = hook(Method::POST, "/mcp/webhooks", credential, target.clone()).await?;
        assert_eq!(reply.status, status, "{credential:?}");
        let reply = hook(Method::DELETE, "/mcp/webhooks/w-1", credential, Value::Null).await?;
        assert_eq!(reply.status, status, "{credential:?}");
    }
    for credential in [None, Some(("authorization", UNKNOWN_TOKEN))] {
        let reply = hook(Method::GET, "/mcp/webhooks", credential, Value::Null).await?;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    }

    // Where it may not send: non-http/https, embedded credentials, or private/loopback IP.
    let rw = Some(("x-api-key", "rw-key"));
    for url in [
        "ftp://hooks.example.com/x",
        "https://user:pass@hooks.example.com/x",
        "https://127.0.0.1/x",
        "https://169.254.169.254/latest/meta-data",
    ] {
        let reply = hook(Method::POST, "/mcp/webhooks", rw, json!({"url": url})).await?;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{url}");
    }

    // Created for all 5 closed-loop types unless told which, listed without its secret, and deleted.
    let reply = hook(Method::POST, "/mcp/webhooks", rw, target.clone()).await?;
    assert_eq!(reply.status, StatusCode::CREATED);
    let body_json = reply.json();
    let created = body_json["subscription"].clone();
    assert_eq!(
        created["eventTypes"],
        json!([
            "fix.regressed",
            "fix.verified",
            "pr.ci_failed",
            "deploy.regressed",
            "insight.code_fault"
        ])
    );
    assert_eq!(created["hasSecret"], json!(true));
    assert!(created.get("secret").is_none());
    assert!(body_json["secret"].as_str().is_some_and(|s| s.len() == 64));

    let reply = hook(Method::GET, "/mcp/webhooks", rw, Value::Null).await?;
    assert_eq!(reply.json()["count"], json!(1));
    assert_eq!(reply.json()["subscriptions"][0]["id"], created["id"]);
    assert_eq!(reply.json()["subscriptions"][0]["hasSecret"], json!(true));
    assert!(reply.json()["subscriptions"][0]
        .get("secret")
        .is_none_or(Value::is_null));

    let id = created["id"].as_str().ok_or("id")?.to_string();
    let uri: &'static str = Box::leak(format!("/mcp/webhooks/{id}").into_boxed_str());
    let reply = hook(Method::DELETE, uri, rw, Value::Null).await?;
    assert_eq!(
        (reply.status, reply.json()["deleted"].clone()),
        (StatusCode::OK, json!(true))
    );
    let reply = hook(Method::DELETE, uri, rw, Value::Null).await?;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);

    // A read-only server manages none at all.
    let (_, read_only) = app_with(
        false,
        WritePolicy {
            read_only: true,
            allow_destructive: false,
        },
    );
    for method in [Method::POST, Method::DELETE] {
        let uri = if method == Method::POST {
            "/mcp/webhooks"
        } else {
            "/mcp/webhooks/w-1"
        };
        let headers = vec![
            ("content-type", "application/json"),
            ("x-api-key", "rw-key"),
        ];
        let reply = call(&read_only, method, uri, &headers, target.to_string()).await?;
        assert_eq!(reply.status, StatusCode::FORBIDDEN);
    }

    // MCP_ALLOW_DESTRUCTIVE=false permits POST /mcp/webhooks but refuses DELETE /mcp/webhooks/:id.
    let (_, no_delete) = app_with(
        false,
        WritePolicy {
            read_only: false,
            allow_destructive: false,
        },
    );
    let headers = vec![
        ("content-type", "application/json"),
        ("x-api-key", "rw-key"),
    ];
    let post_ok = call(
        &no_delete,
        Method::POST,
        "/mcp/webhooks",
        &headers,
        target.to_string(),
    )
    .await?;
    assert_eq!(post_ok.status, StatusCode::CREATED);
    let del_refused = call(
        &no_delete,
        Method::DELETE,
        "/mcp/webhooks/w-1",
        &headers,
        Body::empty(),
    )
    .await?;
    assert_eq!(del_refused.status, StatusCode::FORBIDDEN);
    Ok(())
}

/// A webhook is kept until somebody deletes it, so a key that may not manage them leaves
/// nothing behind, and one that may leaves only a few short ones, whatever it sends.
#[tokio::test]
async fn what_a_key_sends_to_the_webhooks_is_kept_only_in_small_number_and_size() -> TestResult {
    let (_, app) = app();
    let send = async |key: &str, body: &Value| {
        let headers = [("content-type", "application/json"), ("x-api-key", key)];
        call(
            &app,
            Method::POST,
            "/mcp/webhooks",
            &headers,
            body.to_string(),
        )
        .await
    };
    let kept = async || {
        let headers = [("x-api-key", "rw-key")];
        call(&app, Method::GET, "/mcp/webhooks", &headers, Body::empty()).await
    };
    let to = |path: &str| format!("https://hooks.example.com/{path}");
    let many_ids: Vec<String> = (0..2_000).map(|id| id.to_string()).collect();
    let (too_large, bad) = (StatusCode::PAYLOAD_TOO_LARGE, StatusCode::BAD_REQUEST);
    let refused = [
        // A megabyte in one request, as an address or as the names of events.
        (json!({"url": to(&"a".repeat(1_000_000))}), too_large),
        (
            json!({"url": to("1"), "events": vec!["a"; 262_000]}),
            too_large,
        ),
        // What a small request can hold.
        (json!({"url": to(&"a".repeat(60_000))}), bad),
        (json!({"url": to(&"a".repeat(2_048))}), bad),
        (
            json!({"url": to("1"), "eventTypes": vec!["a"; 10_000]}),
            bad,
        ),
        (json!({"url": to("1"), "secret": "s".repeat(60_000)}), bad),
        (
            json!({"url": to("1"), "serviceIds": [&"s".repeat(60_000)]}),
            bad,
        ),
        (json!({"url": to("1"), "codeRepositoryIds": many_ids}), bad),
    ];
    // What it takes: a type named often is one type, and what it does not know it leaves out.
    let taken = json!({
        "url": to("1"),
        "eventTypes": vec!["fix.verified"; 2_000],
        "events": vec!["a"; 2_000],
        "note": "n".repeat(10_000),
    });

    // A key that holds no permission at all.
    for body in refused.iter().map(|(body, _)| body).chain([&taken]) {
        let reply = send("bare-key", body).await?;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{}", reply.text);
    }
    for (body, status) in &refused {
        let reply = send("rw-key", body).await?;
        assert_eq!(reply.status, *status, "{}", reply.text);
    }
    assert_eq!(kept().await?.json()["count"], json!(0));

    for index in 0..30 {
        let reply = send("rw-key", &taken).await?;
        let status = if index < DEFAULT_MAX_WEBHOOK_SUBSCRIPTIONS_PER_PROJECT {
            StatusCode::CREATED
        } else {
            StatusCode::BAD_REQUEST
        };
        assert_eq!(reply.status, status, "{index}: {}", reply.text);
    }
    let reply = kept().await?;
    assert_eq!(reply.json()["count"], json!(20));
    for subscription in reply.json()["subscriptions"].as_array().ok_or("a list")? {
        assert_eq!(subscription["eventTypes"], json!(["fix.verified"]));
    }
    assert!(reply.text.len() < 20 * 1_000, "{}", reply.text.len());
    Ok(())
}

#[test]
fn state_and_servers_describe_themselves_without_secrets() {
    let (state, _) = app();
    let described = format!("{state:?} {:?} {:?}", state.oauth, state.oauth.rate_limiter);
    assert!(described.contains("McpState") && described.contains("total_tools"));
    assert!(
        described.contains("https://mcp.oneuptime.test/mcp") && !described.contains("signing-key")
    );
    assert!(described.contains("mcp_request_window_seconds: 900"));
    assert!(format!("{:?}", CimdResolver::default()).contains("entry_count: 0"));
}

#[tokio::test]
async fn refusals_come_in_nodes_order_and_words() -> TestResult {
    let (_, app) = app();
    let refusal = |reply: &Reply| (reply.status, reply.json());
    let ping = rpc("ping", json!({}));
    let call_tool = rpc(
        "tools/call",
        json!({"name": "list_incidents", "arguments": {}}),
    );

    // Accept: neither JSON nor an event stream, repeated headers read as one.
    let reply = call(
        &app,
        Method::POST,
        "/mcp",
        &[
            ("content-type", "application/json"),
            ("accept", "text/html"),
            ("accept", "image/png"),
        ],
        ping.clone(),
    )
    .await?;
    assert_eq!(
        refusal(&reply),
        (
            StatusCode::NOT_ACCEPTABLE,
            json!({"jsonrpc": "2.0", "id": null, "error": {
                "code": -32000,
                "message": "Not Acceptable: This endpoint responds with application/json or text/event-stream, but the request's Accept header (\"text/html, image/png\") allows neither.",
                "data": {"requestedAccept": "text/html, image/png", "supportedContentTypes": ["application/json", "text/event-stream"]}
            }})
        )
    );

    // A protocol version this server cannot speak.
    let bad_version = [
        ("content-type", "application/json"),
        ("accept", "text/html"),
        ("mcp-protocol-version", "latest"),
    ];
    let reply = call(&app, Method::POST, "/mcp", &bad_version, ping.clone()).await?;
    assert_eq!(
        refusal(&reply),
        (
            StatusCode::BAD_REQUEST,
            json!({"jsonrpc": "2.0", "id": null, "error": {
                "code": -32000,
                "message": "Bad Request: Unsupported MCP protocol version: latest. This server supports 2024-10-07, 2024-11-05, 2025-03-26, 2025-06-18, 2025-11-25. Send an MCP-Protocol-Version header with one of those versions, or omit the header to use the version agreed during initialize.",
                "data": {"requestedProtocolVersion": "latest", "supportedProtocolVersions": SUPPORTED_PROTOCOL_VERSIONS}
            }})
        ),
        "the version is settled before the response format"
    );
    // ...but only once the caller is known and allowed: those refusals come first.
    let reply = call(&app, Method::POST, "/mcp", &bad_version, call_tool.clone()).await?;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);

    // Content-Type: JSON, or a body labelled as text, bytes or nothing, is read as JSON-RPC.
    for label in [
        Some("APPLICATION/JSON; charset=utf-8"),
        Some("text/plain"),
        Some("application/octet-stream; x=y"),
        Some(" "),
        None,
    ] {
        let mut headers = vec![("accept", "application/json")];
        headers.extend(label.map(|l| ("content-type", l)));
        let reply = call(&app, Method::POST, "/mcp", &headers, ping.clone()).await?;
        assert_eq!(reply.json()["result"], json!({}), "{label:?}");
    }
    // Under any other label - or no label and no body - the body is not read, and the
    // transport refuses the request once everything above has passed.
    let unsupported = (
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32000, "message": "Unsupported Media Type: Content-Type must be application/json"}}),
    );
    for (label, body) in [
        (Some("application/xml"), "{not even json"),
        (Some("application/vnd.api+json"), ping.as_str()),
        (Some("; charset=utf-8"), ping.as_str()),
        (None, ""),
    ] {
        let mut headers = vec![("accept", "application/json")];
        headers.extend(label.map(|l| ("content-type", l)));
        let reply = call(&app, Method::POST, "/mcp", &headers, body.to_string()).await?;
        assert_eq!(refusal(&reply), unsupported, "{label:?}");
    }
    let reply = call(
        &app,
        Method::POST,
        "/mcp",
        &[("content-type", "application/xml"), ("accept", "text/html")],
        ping.clone(),
    )
    .await?;
    assert_eq!(reply.status, StatusCode::NOT_ACCEPTABLE);
    // Unread, but still held to the limit.
    let big = vec![b' '; DEFAULT_REQUEST_BODY_BYTES + 1];
    let reply = call(
        &app,
        Method::POST,
        "/mcp",
        &[("content-type", "application/xml")],
        big,
    )
    .await?;
    assert_eq!(reply.status, StatusCode::PAYLOAD_TOO_LARGE);
    Ok(())
}
