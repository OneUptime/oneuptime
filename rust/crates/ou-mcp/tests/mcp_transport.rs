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
        assert_eq!(reply.header("mcp-protocol-version"), Some(version));
        assert_eq!(reply.json()["result"], json!({}));
        assert!(reply.headers.get(header::CONTENT_TYPE).is_some());
    }
    Ok(())
}

#[tokio::test]
async fn get_and_delete_answer_as_nodes_stateless_handler_does() -> TestResult {
    let (state, app) = app();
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

    // DELETE: 200 and nothing else; a session this port issued is forgotten.
    let reply = call(
        &app,
        Method::POST,
        "/mcp",
        &[
            ("content-type", "application/json"),
            ("accept", "application/json"),
        ],
        rpc("initialize", json!({"protocolVersion": "2025-06-18"})),
    )
    .await?;
    let session = reply
        .header("mcp-session-id")
        .ok_or("session id")?
        .to_string();
    assert!(state.is_session_active(&session));
    for headers in [vec![], vec![("mcp-session-id", session.as_str())]] {
        let reply = call(&app, Method::DELETE, "/mcp", &headers, Body::empty()).await?;
        assert_eq!((reply.status, reply.text.as_str()), (StatusCode::OK, ""));
    }
    assert!(!state.is_session_active(&session));
    Ok(())
}
