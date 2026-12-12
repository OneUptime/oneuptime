//! `POST|GET|DELETE /mcp`, the events routes and the REST helpers, pinned to the Node handler in
//! `packages/App/FeatureSet/MCP/Handlers/RouteHandler.ts` and `Utils/TransportNegotiation.ts`
//! where the Rust transport is meant to behave as Node does.

use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt as _;
use ou_mcp::*;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::Arc;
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
            key_name: "RW Key".to_string(),
            permissions: BTreeSet::from(["ProjectOwner".to_string()]),
            can_write: true,
            is_master_admin: false,
        },
    );
    api_keys.insert(
        "ro-key",
        ApiKeyIdentity {
            project_id: Some("proj-1".to_string()),
            key_name: "RO Key".to_string(),
            permissions: BTreeSet::from(["ProjectMember".to_string()]),
            can_write: false,
            is_master_admin: false,
        },
    );
    let base = McpState::new(cfg, policy);
    let state = Arc::new(McpState::with_components(
        Arc::clone(&base.catalog),
        Arc::clone(&base.oauth),
        policy,
        Arc::new(InMemoryMcpBackend::new()),
        api_keys,
    ));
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
    let big = vec![b' '; MAX_MCP_BODY_BYTES + 1];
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
    let reply = post_rpc(&app, vec![b' '; 3 * MAX_MCP_BODY_BYTES]).await?;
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

/// Resources, prompts and the params each method reads are this port's own (see
/// `dispatch_jsonrpc_request`): Node's server offers tools only.
#[tokio::test]
async fn the_ports_own_methods_answer_or_refuse_by_their_params() -> TestResult {
    let (_, app) = app();
    for (method, params) in [
        ("tools/call", json!({})),
        ("resources/read", json!({})),
        ("resources/read", json!({"uri": "oneuptime://nope"})),
        ("prompts/get", json!({})),
        ("prompts/get", json!({"name": "no-such-prompt"})),
    ] {
        let reply = post_rpc(&app, rpc(method, params.clone())).await?;
        assert_eq!(
            reply.json()["error"]["code"].as_i64(),
            Some(JSONRPC_INVALID_PARAMS),
            "{method} {params}"
        );
    }
    let reply = post_rpc(&app, rpc("resources/list", json!({}))).await?;
    let uri = reply.json()["result"]["resources"][0]["uri"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let reply = post_rpc(&app, rpc("resources/read", json!({"uri": uri}))).await?;
    assert_eq!(reply.json()["result"]["contents"][0]["uri"], json!(uri));
    let reply = post_rpc(&app, rpc("prompts/list", json!({}))).await?;
    let prompts = reply.json()["result"]["prompts"].clone();
    let needs_nothing = |prompt: &&Value| {
        prompt["arguments"]
            .as_array()
            .is_none_or(|args| args.iter().all(|a| a["required"] != json!(true)))
    };
    let name = prompts
        .as_array()
        .and_then(|p| p.iter().find(needs_nothing))
        .and_then(|p| p["name"].as_str())
        .ok_or("a prompt without required arguments")?;
    let reply = post_rpc(&app, rpc("prompts/get", json!({"name": name}))).await?;
    assert!(reply.json()["result"].is_object(), "{}", reply.text);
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
    // Write tools need an identity like read tools do; an unknown tool needs none (and is
    // refused by name when called).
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
    let reply = post_rpc(
        &app,
        rpc(
            "tools/call",
            json!({"name": "no_such_tool", "arguments": {}}),
        ),
    )
    .await?;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.json()["result"]["isError"], json!(true));

    // A read-only key lists no write tools; a read-write key lists them.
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
    assert!(rw.contains("create_incident") && !ro.contains("create_incident"));
    assert!(ro.contains("list_incidents"));

    // A verified key calls a tool in its project, and the call is audited under the key's name.
    let reply = post_rpc_as(
        &app,
        ("x-api-key", "rw-key"),
        rpc(
            "tools/call",
            json!({"name": "list_incidents", "arguments": {}}),
        ),
    )
    .await?;
    assert_eq!(
        reply.json()["result"]["isError"],
        json!(false),
        "{}",
        reply.text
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
    assert!(!McpCredential::None.can_write());
    Ok(())
}

#[tokio::test]
async fn an_unknown_toolset_is_refused_naming_it() -> TestResult {
    let (_, app) = app();
    // Node answers a JSON-RPC -32602 naming every unknown toolset; the wording here is the
    // catalog's (follow-up, with the catalog rewrite), so only the status and names are pinned.
    for (method, uri, body) in [
        (Method::POST, "/mcp?toolsets=nope", rpc("ping", json!({}))),
        (Method::GET, "/mcp/tools?toolsets=nope", String::new()),
    ] {
        let reply = call(&app, method, uri, JSON, body).await?;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
        assert!(reply.text.contains("nope"), "{}", reply.text);
    }
    let reply = call(
        &app,
        Method::GET,
        "/mcp/tools?toolsets=core",
        &[],
        Body::empty(),
    )
    .await?;
    assert!(reply.json()["count"].as_u64().is_some_and(|n| n > 0));
    let reply = call(&app, Method::GET, "/mcp/health", &[], Body::empty()).await?;
    assert_eq!(reply.json()["status"], "ok");
    Ok(())
}

const UNKNOWN_TOKEN: &str = "Bearer oumcp_at_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

// The events and webhook routes below are this port's in-memory stand-in for Node's
// McpEventsRouteHandler (database-backed subscriptions, event filters, input validation); what
// they share with Node - who may call them, and with what - is pinned, the rest is their own.

#[tokio::test]
async fn the_event_stream_replays_a_projects_own_events_to_its_own_credential() -> TestResult {
    let (state, app) = app();
    let events = |headers: Vec<(&'static str, &'static str)>| {
        let app = app.clone();
        async move { call(&app, Method::GET, "/mcp/events", &headers, Body::empty()).await }
    };
    // No identity, or one that does not check out.
    let reply = events(vec![]).await?;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        reply.json()["error_description"],
        "Authentication is required to stream MCP events."
    );
    let reply = events(vec![("authorization", UNKNOWN_TOKEN)]).await?;
    assert_eq!(
        reply.json()["error_description"],
        "The access token is invalid, expired or has been revoked."
    );

    // The buffer keeps the newest 500 events, of every project.
    for n in 0..500 {
        state.publish_event("proj-1", "incident.created", json!({"n": n}));
    }
    state.publish_event("proj-2", "incident.created", json!({"n": "elsewhere"}));
    let reply = events(vec![("x-api-key", "rw-key")]).await?;
    assert_eq!(reply.header("content-type"), Some("text/event-stream"));
    assert!(reply.text.starts_with(": connected\n"));
    assert_eq!(reply.text.matches("event: incident.created").count(), 499);
    assert!(reply.text.contains("id: 2\n") && !reply.text.contains("id: 1\n"));
    assert!(!reply.text.contains("elsewhere"));
    // Resumed after the last one it saw.
    let reply = events(vec![("x-api-key", "rw-key"), ("last-event-id", "499")]).await?;
    assert_eq!(reply.text.matches("event: incident.created").count(), 1);
    assert!(reply.text.contains("data: {\"n\":499}"));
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

    // Where it may not send: not https, or not public.
    let rw = Some(("x-api-key", "rw-key"));
    for url in ["http://hooks.example.com/x", "https://127.0.0.1/x"] {
        let reply = hook(Method::POST, "/mcp/webhooks", rw, json!({"url": url})).await?;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{url}");
    }

    // Created for every event unless told which, listed without its secret, and deleted.
    let reply = hook(Method::POST, "/mcp/webhooks", rw, target.clone()).await?;
    assert_eq!(reply.status, StatusCode::CREATED);
    let created = reply.json()["webhook"].clone();
    assert_eq!(created["events"], json!(["*"]));
    assert!(created["secret"]
        .as_str()
        .is_some_and(|s| s.starts_with("whsec_")));
    let reply = hook(Method::GET, "/mcp/webhooks", rw, Value::Null).await?;
    assert_eq!(reply.json()["webhooks"][0]["id"], created["id"]);
    assert!(reply.json()["webhooks"][0]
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
        let mut headers = vec![
            ("content-type", "application/json"),
            ("x-api-key", "rw-key"),
        ];
        headers.truncate(2);
        let reply = call(&read_only, method, uri, &headers, target.to_string()).await?;
        assert_eq!(reply.status, StatusCode::FORBIDDEN);
    }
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
    let big = vec![b' '; MAX_MCP_BODY_BYTES + 1];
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
