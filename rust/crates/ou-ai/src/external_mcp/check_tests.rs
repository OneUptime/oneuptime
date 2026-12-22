use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use ou_config::EnvSource;
use ou_db_pg::{DbError, InteractionProps};
use ou_http_kit::AllowlistEntry;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::{
    call_tool, describe_connected, read_tools, record_connection, recorded_connection,
    run_connection_check, ExternalMcpServerConnectionCheck, ExternalMcpSettings,
};
use crate::external_mcp::client::{McpServerHandshake, McpTransport};
use crate::external_mcp::egress::McpEgress;
use crate::external_mcp::error::FailureKind;
use crate::external_mcp::js_json::{to_value, JsJson};
use crate::external_mcp::runner_proxy::ProxyTransportMode;
use crate::external_mcp::store::{
    ExternalMcpServerStore, McpProxyJob, McpProxyRunner, RunnerJobState, StoredMcpServer,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug, Default)]
struct StubMcpStore {
    fail_record: bool,
}

#[async_trait]
impl ExternalMcpServerStore for StubMcpStore {
    async fn server_to_test(
        &self,
        _id: Uuid,
        _props: &InteractionProps,
    ) -> Result<Option<StoredMcpServer>, DbError> {
        Ok(None)
    }

    async fn record_connection(&self, _id: Uuid, _data: Map<String, Value>) -> Result<(), DbError> {
        if self.fail_record {
            Err(DbError::Database("write failed".to_string()))
        } else {
            Ok(())
        }
    }

    async fn find_runner(&self, _id: Uuid) -> Result<Option<McpProxyRunner>, String> {
        Ok(None)
    }

    async fn insert_mcp_proxy_job(&self, _job: &McpProxyJob) -> Result<(), String> {
        Ok(())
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

fn empty_server(url: Option<&str>) -> StoredMcpServer {
    StoredMcpServer {
        id: Uuid::new_v4(),
        project_id: Some(Uuid::new_v4()),
        name: Some("Demo MCP".to_string()),
        url: url.map(str::to_string),
        auth_type: Some(json!("None")),
        bearer_token: None,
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

#[tokio::test]
async fn external_mcp_settings_describe_record_and_oauth_retry_are_covered() -> TestResult {
    // ExternalMcpSettings::from_env
    let env = EnvSource::from_pairs([
        ("BILLING_ENABLED", "true"),
        ("HTTP_PROXY", "http://proxy.local:8080"),
        ("NO_PROXY", "localhost"),
        ("APP_VERSION", "19.1.0"),
    ]);
    let mut warnings = Vec::new();
    let settings = ExternalMcpSettings::from_env(&env, &mut warnings);
    assert!(settings.egress.block_private);
    assert_eq!(
        settings.user_agent(),
        "OneUptime/19.1.0 (+https://oneuptime.com)"
    );
    assert_eq!(settings.client_info().version, "19.1.0");

    // describe_connected: stdio proxy, 0 tools, 1 tool, multiple tools
    let hs_stdio = McpServerHandshake {
        transport: McpTransport::StreamableHttp,
        proxy_transport_mode: Some(ProxyTransportMode::Stdio),
        server_name: None,
        server_title: None,
        server_version: None,
        protocol_version: "2025-03-26".to_string(),
        instructions: None,
        offers_tools: true,
    };
    assert!(describe_connected(&hs_stdio, &[]).contains("Runner stdio proxy"));
    assert!(
        describe_connected(&hs_stdio, &[json!({"name": "get_x", "readsOnly": true})])
            .contains("1 tool, 1 of them only reads")
    );

    // recorded_connection failure & success + record_connection error log
    let fail_check = ExternalMcpServerConnectionCheck {
        is_connected: false,
        message: "boom".to_string(),
        failure_kind: Some(FailureKind::Other),
        transport: None,
        server_name: None,
        server_version: None,
        protocol_version: None,
        tools: Vec::new(),
        tools_left_out: 0,
        duration_in_ms: 5,
    };
    let rec_fail = recorded_connection(&fail_check);
    assert_eq!(rec_fail.get("lastError"), Some(&json!("boom")));
    let _serialized = serde_json::to_string(&fail_check)?;

    let ok_check = ExternalMcpServerConnectionCheck {
        is_connected: true,
        message: "ok".to_string(),
        failure_kind: None,
        transport: Some(McpTransport::StreamableHttp),
        server_name: Some("Srv".to_string()),
        server_version: Some("1.0".to_string()),
        protocol_version: Some("2025-03-26".to_string()),
        tools: vec![json!({"name": "ping"})],
        tools_left_out: 0,
        duration_in_ms: 10,
    };
    let rec_ok = recorded_connection(&ok_check);
    assert_eq!(rec_ok.get("serverName"), Some(&json!("Srv")));
    let _serialized_ok = serde_json::to_string(&ok_check)?;

    let failing_store = StubMcpStore { fail_record: true };
    record_connection(&failing_store, &empty_server(None), &ok_check).await;

    // Invalid Runner proxy config errors out in session and run_connection_check
    let mut bad_proxy_server = empty_server(Some("http://127.0.0.1:9"));
    bad_proxy_server.headers = Some(json!({
        "_oneuptimeRunnerProxy": { "runnerId": "not-a-uuid" }
    }));
    let allow_local = ExternalMcpSettings {
        egress: McpEgress {
            block_private: false,
            allowlist: AllowlistEntry::parse("127.0.0.1/32").into_iter().collect(),
            ..McpEgress::default()
        },
        ..ExternalMcpSettings::default()
    };
    assert!(read_tools(&failing_store, &bad_proxy_server, &allow_local)
        .await
        .is_err());
    assert!(
        run_connection_check(&failing_store, &bad_proxy_server, &allow_local)
            .await
            .is_err()
    );

    // Runner proxy server with no project_id errors cleanly
    let mut no_proj_proxy = empty_server(Some("http://127.0.0.1:9"));
    no_proj_proxy.project_id = None;
    no_proj_proxy.headers = Some(json!({
        "_oneuptimeRunnerProxy": {
            "runnerId": Uuid::new_v4().to_string(),
            "transportMode": "PrivateHttp"
        }
    }));
    assert!(read_tools(&failing_store, &no_proj_proxy, &allow_local)
        .await
        .is_err());

    // Live loopback MCP Streamable HTTP server testing OAuth 401 token refresh on connect,
    // list_tools, and call_tool + run_connection_check!
    let token_calls = Arc::new(AtomicUsize::new(0));
    let mcp_calls = Arc::new(AtomicUsize::new(0));
    let tc = Arc::clone(&token_calls);
    let mc = Arc::clone(&mcp_calls);

    let app = Router::new()
        .route(
            "/oauth/token",
            post(move || {
                let tc = Arc::clone(&tc);
                async move {
                    let n = tc.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::OK,
                        Json(json!({
                            "access_token": format!("tok-{n}"),
                            "token_type": "Bearer",
                            "expires_in": 3600
                        })),
                    )
                }
            }),
        )
        .route(
            "/mcp",
            post(move |headers: HeaderMap, Json(body): Json<Value>| {
                let mc = Arc::clone(&mc);
                async move {
                    let call_no = mc.fetch_add(1, Ordering::SeqCst);
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    let method = body.get("method").and_then(Value::as_str).unwrap_or("");
                    // Force a 401 once on first call with tok-0 to exercise start_again() retry!
                    if call_no == 0 && auth.contains("tok-0") {
                        return (StatusCode::UNAUTHORIZED, Json(json!({"error": "expired"})));
                    }
                    let id = body.get("id").cloned().unwrap_or(json!(1));
                    let resp = match method {
                        "initialize" => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "protocolVersion": "2025-03-26",
                                "capabilities": { "tools": {} },
                                "serverInfo": { "name": "mock-mcp", "version": "1.0.0" }
                            }
                        }),
                        "notifications/initialized" => json!({"jsonrpc": "2.0", "result": {}}),
                        "tools/list" => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "tools": [{
                                    "name": "ping",
                                    "description": "Ping tool",
                                    "inputSchema": { "type": "object", "properties": {} },
                                    "annotations": { "readOnlyHint": true }
                                }]
                            }
                        }),
                        "tools/call" => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "content": [{ "type": "text", "text": "pong" }]
                            }
                        }),
                        _ => json!({"jsonrpc": "2.0", "id": id, "result": {}}),
                    };
                    (StatusCode::OK, Json(resp))
                }
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let mut oauth_server = empty_server(Some(&format!("http://{addr}/mcp")));
    oauth_server.auth_type = Some(json!("OAuthClientCredentials"));
    oauth_server.oauth_token_url = Some(format!("http://{addr}/oauth/token"));
    oauth_server.oauth_client_id = Some("cid".to_string());
    oauth_server.oauth_client_secret = Some("csecret".to_string());

    let check = run_connection_check(&failing_store, &oauth_server, &allow_local)
        .await
        .map_err(|e| e.message)?;
    assert!(check.is_connected);
    assert_eq!(check.tools.len(), 1);
    assert!(token_calls.load(Ordering::SeqCst) >= 2);

    let tools = read_tools(&failing_store, &oauth_server, &allow_local)
        .await
        .map_err(|e| format!("read_tools: {e}"))?;
    assert_eq!(tools.tools.len(), 1);

    let args = JsJson::Object(Vec::new());
    let (res, secrets) = call_tool(
        &failing_store,
        &oauth_server,
        &allow_local,
        "ping",
        &args,
        5000,
    )
    .await
    .map_err(|e| format!("call_tool: {e}"))?;
    assert!(to_value(&res).to_string().contains("pong"));
    assert!(secrets.iter().any(|s| s == "csecret"));

    srv.abort();
    Ok(())
}
