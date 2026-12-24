//! Scripts, and what Node's VMRunner answered for each: what it returned
//! (`ret`), the error it failed with (`err`) and what it logged (`logs`). Two
//! answers are ours: an object that is thrown is shown in the error, and a
//! thousand calls that wait for each other do not go too deep.
//! Scripts are written for Node, where V8 ran them until #13880, so a
//! promise, a generator or a request has to do here what it did there
//! (#16961, #16962).

use axum::extract::Request;
use axum::http::header::CONTENT_TYPE;
use axum::http::StatusCode;
use axum::{Json, Router};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_sandbox::{SandboxOptions, SandboxRunner};
use serde::Deserialize;
use serde_json::{json, Value};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Promises, `async` functions, timers, generators and iterators.
const PROMISES: &str = include_str!("../fixtures/node_promises_and_generators.json");

/// Requests to a server that takes 50 ms to answer, and the bodies it gets.
const REQUESTS: &str = include_str!("../fixtures/node_requests.json");

#[derive(Debug, Deserialize)]
struct Script {
    name: String,
    code: String,
    #[serde(default)]
    ret: Value,
    err: Option<String>,
    #[serde(default)]
    logs: Vec<String>,
    /// The time the script has, where that is what it is about.
    #[serde(rename = "timeoutMs", default = "enough")]
    timeout_ms: u64,
}

fn enough() -> u64 {
    30_000
}

/// Runs each script after `before`, some at a time, and holds it to Node's
/// answer.
async fn check(scripts: &str, before: &str) -> TestResult {
    let scripts: Vec<Script> = serde_json::from_str(scripts)?;
    let at_once = Arc::new(Semaphore::new(16));
    let mut runs = JoinSet::new();
    for script in scripts {
        let at_once = Arc::clone(&at_once);
        let code = format!("{before}{}", script.code);
        runs.spawn(async move {
            let _held = at_once.acquire().await;
            let options = SandboxOptions {
                script_timeout_ms: script.timeout_ms,
                http_policy: SsrfPolicy {
                    allowlist: AllowlistEntry::parse("127.0.0.0/8").into_iter().collect(),
                    ..SsrfPolicy::default()
                },
                ..SandboxOptions::default()
            };
            (script, SandboxRunner::new().run_code(&code, options).await)
        });
    }
    let mut wrong = Vec::new();
    while let Some(run) = runs.join_next().await {
        let (script, result) = run?;
        let is_right = result.script_error == script.err
            && result.log_messages == script.logs
            && (script.err.is_some() || result.return_value == script.ret);
        if !is_right {
            wrong.push(format!("{}: {result:#?}, and not {script:#?}", script.name));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn promises_and_generators_work_as_in_node() -> TestResult {
    check(PROMISES, "").await
}

/// Answers `/ok` and `/fails` after 50 ms and `/slow` after a while, and
/// `/echo` with the body and the content type it got.
async fn answer(request: Request) -> (StatusCode, Json<Value>) {
    let method = request.method().to_string();
    let content_type = request.headers().get(CONTENT_TYPE).cloned();
    let path = request.uri().path().to_string();
    let body = axum::body::to_bytes(request.into_body(), 1024 * 1024)
        .await
        .unwrap_or_default();
    let body = String::from_utf8_lossy(&body).into_owned();
    let (wait, status) = match path.as_str() {
        "/ok" => (50, StatusCode::OK),
        "/fails" => (50, StatusCode::INTERNAL_SERVER_ERROR),
        "/slow" => (3_000, StatusCode::OK),
        _ => (0, StatusCode::OK),
    };
    tokio::time::sleep(Duration::from_millis(wait)).await;
    let answer = match path.as_str() {
        "/ok" => json!({ "answer": 42, "method": method, "body": body }),
        "/fails" => json!({ "error": "down" }),
        _ => {
            let content_type = content_type.as_ref().and_then(|value| value.to_str().ok());
            json!({ "method": method, "type": content_type, "body": body })
        }
    };
    (status, Json(answer))
}

#[tokio::test(flavor = "multi_thread")]
async fn requests_work_as_in_node() -> TestResult {
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).await?;
    let base = format!("http://{}", listener.local_addr()?);
    let server =
        tokio::spawn(async move { axum::serve(listener, Router::new().fallback(answer)).await });
    let before = format!(r#"const BASE = "{base}", CLOSED = "http://127.0.0.1:1/";"#);
    let checked = check(REQUESTS, &before).await;
    server.abort();
    checked
}
