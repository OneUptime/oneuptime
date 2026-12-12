//! An MCP proxy step on the Runner: how it finds the MCP server and what it
//! sends it.

use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use ou_config::EnvSource;
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_runbook::{
    ClaimedRunnerJob, RunbookStepType, RunnerConfig, RunnerJobOrigin, RunnerJobResult,
    RunnerStepExecutor,
};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// An MCP server on 127.0.0.1 that answers with the `x-fine` and
/// `x-number` headers it was sent; returns its port.
async fn mcp_server() -> Result<u16, Box<dyn std::error::Error>> {
    let app = Router::new().route(
        "/mcp",
        post(|headers: HeaderMap| async move {
            let header = |name: &str| {
                headers
                    .get(name)
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_string)
            };
            (
                StatusCode::OK,
                Json(json!({"fine": header("x-fine"), "number": header("x-number")})),
            )
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move { axum::serve(listener, app).await });
    Ok(port)
}

async fn mcp(credential: Value) -> Result<RunnerJobResult, Box<dyn std::error::Error>> {
    let mut executor = RunnerStepExecutor::new(
        RunnerConfig::from_env(&EnvSource::new())?,
        "runner-key-for-mcp-tests",
    );
    executor.mcp_ssrf_policy = SsrfPolicy {
        allowlist: ["127.0.0.1", "::1"]
            .into_iter()
            .filter_map(AllowlistEntry::parse)
            .collect(),
        ..SsrfPolicy::default()
    };
    Ok(executor
        .execute(&ClaimedRunnerJob {
            job_id: Uuid::new_v4(),
            runbook_execution_id: None,
            origin: RunnerJobOrigin::Runbook,
            step_id: "s1".to_string(),
            step_type: RunbookStepType::McpProxy,
            script: String::new(),
            payload: json!({}),
            credential: Some(credential),
            inputs: json!({}),
            trigger: None,
            timeout_in_ms: 10_000,
            lease_expires_at: None,
            secret_values: Vec::new(),
        })
        .await)
}

#[tokio::test]
async fn an_mcp_step_sends_only_the_headers_that_can_be_sent() -> TestResult {
    let port = mcp_server().await?;
    let result = mcp(json!({
        "endpoint": format!("http://127.0.0.1:{port}/mcp"),
        "headers": {"bad header": "x", "X-Number": 5, "X-Newline": "a\nb", "X-Fine": "yes"},
    }))
    .await?;
    assert!(result.success, "{result:?}");
    let answer: Value = serde_json::from_str(&result.output)?;
    assert_eq!(answer, json!({"fine": "yes", "number": null}));
    Ok(())
}

#[tokio::test]
async fn an_mcp_step_finds_its_server_by_name() -> TestResult {
    let port = mcp_server().await?;
    let by_name = mcp(json!({"endpoint": format!("http://localhost:{port}/mcp")})).await?;
    // The name resolved: whatever the address policy then decides, it was
    // not for want of an address.
    assert!(
        by_name
            .error_message
            .as_deref()
            .is_none_or(|message| !message.contains("DNS")),
        "{by_name:?}"
    );
    let nowhere = mcp(json!({"endpoint": "http://no-such-host.invalid/mcp"})).await?;
    assert!(!nowhere.success);
    assert!(
        nowhere
            .error_message
            .as_deref()
            .is_some_and(|message| message.starts_with("MCP endpoint DNS failed: ")),
        "{nowhere:?}"
    );
    Ok(())
}

#[tokio::test]
async fn an_mcp_step_without_its_request_is_refused_before_it_reaches_a_server() -> TestResult {
    let executor = RunnerStepExecutor::new(
        RunnerConfig::from_env(&EnvSource::new())?,
        "runner-key-for-mcp-tests",
    );
    let refused = executor
        .execute(&ClaimedRunnerJob {
            job_id: Uuid::new_v4(),
            runbook_execution_id: None,
            origin: RunnerJobOrigin::Runbook,
            step_id: "s1".to_string(),
            step_type: RunbookStepType::McpProxy,
            script: String::new(),
            payload: Value::Null,
            credential: Some(json!({"endpoint": "http://127.0.0.1:9/mcp"})),
            inputs: json!({}),
            trigger: None,
            timeout_in_ms: 10_000,
            lease_expires_at: None,
            secret_values: Vec::new(),
        })
        .await;
    // Node's prepareStep, in its words.
    assert_eq!(
        refused,
        RunnerJobResult {
            success: false,
            output: String::new(),
            exit_code: None,
            error_message: Some("MCP proxy job arrived without its request payload.".to_string()),
        }
    );
    Ok(())
}
