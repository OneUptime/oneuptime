use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use axum::extract::Json;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::Router;
use ou_db_pg::{DbError, InteractionProps};
use ou_http_kit::ssrf::AllowlistEntry;
use ou_testkit::tool_schemas::lists_without_items;
use serde_json::{json, Map, Value};
use tokio::net::TcpListener;
use uuid::Uuid;

use super::*;
use crate::external_mcp::check::ExternalMcpSettings;
use crate::external_mcp::store::{
    ExternalMcpServerStore, McpProxyJob, McpProxyRunner, RunnerJobState, StoredMcpServer,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn map_of(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

#[derive(Debug)]
struct StubMcpStore {
    servers: Vec<(StoredMcpServer, Option<String>)>,
    marks: Vec<(String, String)>,
    ai_on: Result<bool, String>,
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
        Ok(())
    }
    async fn servers_for_run(
        &self,
        _project_id: Uuid,
    ) -> Result<Vec<(StoredMcpServer, Option<String>)>, String> {
        Ok(self.servers.clone())
    }
    async fn is_ai_on(&self, _project_id: Uuid) -> Result<bool, String> {
        self.ai_on.clone()
    }
    async fn read_only_marks(&self, _id: Uuid) -> Result<Vec<(String, String)>, String> {
        Ok(self.marks.clone())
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

#[derive(Debug)]
struct StubChangeHandler {
    run_now: bool,
    finished_called: AtomicBool,
}

#[async_trait]
impl McpChangeHandler for StubChangeHandler {
    async fn decide(&self, _request: McpChangeRequest) -> McpChangeDecision {
        if self.run_now {
            McpChangeDecision::Run(1)
        } else {
            McpChangeDecision::NotRun("Recorded for human approval.".to_string())
        }
    }
    async fn finished(&self, _number: usize, _outcome: McpChangeOutcome) {
        self.finished_called.store(true, Ordering::SeqCst);
    }
}

fn stored_server(project_id: Uuid, name: Option<&str>, url: &str) -> StoredMcpServer {
    StoredMcpServer {
        id: Uuid::new_v4(),
        project_id: Some(project_id),
        name: name.map(str::to_string),
        url: Some(url.to_string()),
        auth_type: Some(json!("None")),
        bearer_token: None,
        headers: None,
        oauth_token_url: None,
        oauth_client_id: None,
        oauth_client_secret: None,
        oauth_scope: None,
        oauth_audience: None,
        tool_call_timeout_in_seconds: Some(json!(5)),
        is_enabled: Some(true),
    }
}

#[tokio::test]
async fn mcp_run_toolkit_covers_list_call_lapsed_change_handler_and_error_guards() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let app = Router::new().route(
        "/mcp",
        post(|Json(req): Json<Value>| async move {
            let id = req.get("id").cloned().unwrap_or(json!(1));
            let method = req.get("method").and_then(Value::as_str).unwrap_or("");
            let mut headers = HeaderMap::new();
            headers.insert(
                "content-type",
                axum::http::HeaderValue::from_static("application/json"),
            );
            let body = match method {
                "initialize" => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": "2025-03-26",
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "mock-mcp", "version": "1.0"}
                    }
                }),
                "tools/list" => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "tools": [
                            {
                                "name": "read_pods",
                                "description": "Read pod status",
                                "inputSchema": {"type": "object", "properties": {"ns": {"type": "string"}}},
                                "annotations": {"readOnlyHint": true}
                            },
                            {
                                "name": "restart_pod",
                                "description": "Restart a pod",
                                "inputSchema": {"type": "object", "properties": {"pod": {"type": "string"}}},
                                "annotations": {"readOnlyHint": false}
                            },
                            {
                                "name": "lapsed_tool",
                                "description": "Changed since marked read-only",
                                "inputSchema": {"type": "object", "properties": {}}
                            }
                        ]
                    }
                }),
                "tools/call" => {
                    let tool = req
                        .pointer("/params/name")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if tool == "restart_pod"
                        && req.pointer("/params/arguments/pod").and_then(Value::as_str)
                            == Some("err-pod")
                    {
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "isError": true,
                                "content": [{"type": "text", "text": "pod not found"}]
                            }
                        })
                    } else {
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "isError": false,
                                "content": [
                                    {"type": "text", "text": "restarted ok"},
                                    {"type": "audio", "mimeType": "audio/wav", "data": "AA=="}
                                ]
                            }
                        })
                    }
                }
                _ => json!({"jsonrpc": "2.0", "id": id, "result": {}}),
            };
            (StatusCode::OK, headers, body.to_string())
        }),
    );
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let project_id = Uuid::new_v4();
    let ok_url = format!("http://{addr}/mcp");
    let srv_ok = stored_server(project_id, Some("ClusterMCP"), &ok_url);
    let srv_dup = stored_server(project_id, Some("ClusterMCP"), "http://127.0.0.1:1/mcp");
    let srv_blank = stored_server(project_id, Some("   "), "http://127.0.0.1:1/mcp");

    let store = Arc::new(StubMcpStore {
        servers: vec![
            (srv_ok.clone(), Some("Reads cluster state".to_string())),
            (srv_dup, None),
            (srv_blank, None),
        ],
        // Stale fingerprint for lapsed_tool triggers MarkLapsed!
        marks: vec![("lapsed_tool".to_string(), "stale-fp-123".to_string())],
        ai_on: Ok(true),
    });
    let mut settings = ExternalMcpSettings::default();
    settings
        .egress
        .allowlist
        .push(AllowlistEntry::Ipv4Cidr(u32::from(Ipv4Addr::LOCALHOST), 32));
    let access = ExternalMcpAccess {
        store: store.clone(),
        settings: settings.clone(),
    };

    // 1. Investigation toolkit: deduplicates duplicate/blank labels, generates addendum & fix_call_tool
    let inv = McpRunToolkit::for_run(
        access.clone(),
        project_id,
        &McpServerAllowance::Every,
        McpPurpose::Investigation,
    )
    .await?
    .ok_or("expected toolkit")?;
    assert!(McpRunToolkit::is_tool(LIST_MCP_TOOLS));
    assert!(McpRunToolkit::is_tool(CALL_MCP_TOOL));
    assert!(!McpRunToolkit::is_tool("query_logs"));
    assert!(inv.addendum().contains("ClusterMCP (2)"));
    assert!(inv.addendum().contains("MCP server"));
    let call_def = inv.fix_call_tool();
    assert_eq!(call_def.name, CALL_MCP_TOOL);
    assert!(lists_without_items(&call_def.input_schema).is_empty());

    // list_mcp_tools: unknown server + valid server + all servers (includes unreachable server error)
    assert!(
        !inv.execute(LIST_MCP_TOOLS, &map_of(json!({"server": "NoSuch"})))
            .await
            .success
    );
    let listed = inv
        .execute(LIST_MCP_TOOLS, &map_of(json!({"server": "ClusterMCP"})))
        .await;
    assert!(listed.success);
    assert!(listed.text.contains("read_pods"));
    let listed_all = inv.execute(LIST_MCP_TOOLS, &Map::new()).await;
    assert!(listed_all.text.contains("ClusterMCP (2)"));

    // call_mcp_tool validation & refusal paths
    assert!(!inv.execute(CALL_MCP_TOOL, &Map::new()).await.success);
    assert!(
        !inv.execute(CALL_MCP_TOOL, &map_of(json!({"server": "Ghost"})))
            .await
            .success
    );
    assert!(
        !inv.execute(CALL_MCP_TOOL, &map_of(json!({"server": "ClusterMCP"})))
            .await
            .success
    );
    assert!(
        !inv.execute(
            CALL_MCP_TOOL,
            &map_of(json!({"server": "ClusterMCP", "tool": "read_pods", "arguments": 42}))
        )
        .await
        .success
    );
    assert!(
        !inv.execute(
            CALL_MCP_TOOL,
            &map_of(json!({
                "server": "ClusterMCP",
                "tool": "read_pods",
                "arguments": {"blob": "x".repeat(MAX_ARGUMENTS_CHARS + 50)}
            }))
        )
        .await
        .success
    );
    assert!(
        !inv.execute(
            CALL_MCP_TOOL,
            &map_of(json!({"server": "ClusterMCP (2)", "tool": "read_pods"}))
        )
        .await
        .success
    );
    assert!(
        !inv.execute(
            CALL_MCP_TOOL,
            &map_of(json!({"server": "ClusterMCP", "tool": "no_such_tool"}))
        )
        .await
        .success
    );
    // Write tool & MarkLapsed tool refused in Investigation mode
    let write_refused = inv
        .execute(
            CALL_MCP_TOOL,
            &map_of(json!({"server": "ClusterMCP", "tool": "restart_pod", "arguments": "{\"pod\":\"p1\"}"})),
        )
        .await;
    assert!(!write_refused.success);
    assert!(write_refused.text.contains("may change something"));
    let lapsed_refused = inv
        .execute(
            CALL_MCP_TOOL,
            &map_of(json!({"server": "ClusterMCP", "tool": "lapsed_tool"})),
        )
        .await;
    assert!(!lapsed_refused.success);
    assert!(lapsed_refused.text.contains("changed it since"));

    // Happy read-only call
    let read_ok = inv
        .execute(
            CALL_MCP_TOOL,
            &map_of(
                json!({"server": "ClusterMCP", "tool": "read_pods", "arguments": {"ns": "prod"}}),
            ),
        )
        .await;
    assert!(read_ok.success);
    assert!(read_ok.text.contains("restarted ok"));

    // 2. Remediation toolkit with change_handler: NotRun + Run (success + isError)
    let rem_not_run = McpRunToolkit::for_run(
        access.clone(),
        project_id,
        &McpServerAllowance::Only([srv_ok.id].into_iter().collect()),
        McpPurpose::Remediation,
    )
    .await?
    .ok_or("expected rem toolkit")?
    .with_change_handler(Arc::new(StubChangeHandler {
        run_now: false,
        finished_called: AtomicBool::new(false),
    }));
    assert!(rem_not_run.addendum().contains("working out the fix"));
    let not_run_out = rem_not_run
        .execute(
            CALL_MCP_TOOL,
            &map_of(
                json!({"server": "ClusterMCP", "tool": "restart_pod", "arguments": {"pod": "p1"}}),
            ),
        )
        .await;
    assert!(not_run_out.success);
    assert_eq!(not_run_out.row_count, Some(0));

    let run_handler = Arc::new(StubChangeHandler {
        run_now: true,
        finished_called: AtomicBool::new(false),
    });
    let rem_run = McpRunToolkit::for_run(
        access.clone(),
        project_id,
        &McpServerAllowance::Only([srv_ok.id].into_iter().collect()),
        McpPurpose::Remediation,
    )
    .await?
    .ok_or("expected rem run toolkit")?
    .with_change_handler(Arc::clone(&run_handler) as Arc<dyn McpChangeHandler>);
    let err_call = rem_run
        .execute(
            CALL_MCP_TOOL,
            &map_of(json!({"server": "ClusterMCP", "tool": "restart_pod", "arguments": {"pod": "err-pod"}})),
        )
        .await;
    assert!(err_call.success);
    assert!(err_call.text.contains("reported an error"));
    assert!(run_handler.finished_called.load(Ordering::SeqCst));

    // Direct call_server_tool & server_tools_now
    let tools_now = server_tools_now(&access, &srv_ok).await?;
    assert_eq!(tools_now.len(), 3);
    let (is_err, text) = call_server_tool(
        &access,
        &srv_ok,
        "read_pods",
        &map_of(json!({"ns": "prod"})),
        None,
        Some(5_000),
        1_000,
    )
    .await?;
    assert!(!is_err);
    assert!(text.contains("restarted ok"));

    // 3. AI off & AI unconfirmed guards in execute()
    for (ai_on, expected) in [
        (Ok(false), AI_OFF),
        (Err("db down".to_string()), AI_UNCONFIRMED),
    ] {
        let off_store = Arc::new(StubMcpStore {
            servers: vec![(srv_ok.clone(), None)],
            marks: Vec::new(),
            ai_on,
        });
        let off_tk = McpRunToolkit::for_run(
            ExternalMcpAccess {
                store: off_store,
                settings: settings.clone(),
            },
            project_id,
            &McpServerAllowance::Every,
            McpPurpose::Answer,
        )
        .await?
        .ok_or("expected answer toolkit")?;
        assert!(off_tk.addendum().contains("person asking"));
        let res = off_tk.execute(LIST_MCP_TOOLS, &Map::new()).await;
        assert!(!res.success);
        assert_eq!(res.text, expected);
    }

    server_task.abort();
    Ok(())
}
