//! The HTTP request step against Node's `runHttpStep`
//! (`packages/App/FeatureSet/Runbook/Services/StepExecutors.ts`) and the
//! egress guard it sends through
//! (`packages/Common/Server/Utils/DataSource/EgressGuard.ts`, label
//! "Runbook HTTP step").

use axum::{
    http::{header, HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post},
    Router,
};
use chrono::Utc;
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_runbook::{
    DefaultWorkerStepExecutor, InMemoryRunbookQueue, Runbook, RunbookExecutionEngine,
    RunbookExecutionStatus, RunbookStep, RunbookStepExecutionState, RunbookStepExecutionStatus,
    RunbookStepType, RunbookTriggerType, StartRunbookRequest, WorkerStepExecutor,
};
use serde_json::{json, Value};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn http_step(payload: Value) -> RunbookStep {
    RunbookStep {
        id: "http".to_string(),
        name: "Call the API".to_string(),
        step_type: RunbookStepType::HttpRequest,
        script: String::new(),
        payload,
        runner_id: None,
        resource_ai_agent_id: None,
        cluster_identifier: None,
        resource_identifier: None,
        external_mcp_server_id: None,
        secret_variable_names: Vec::new(),
        claim_timeout_ms: None,
        timeout_in_ms: 5_000,
        continue_on_error: false,
        order: None,
        require_approval_before_running: false,
        require_approval: false,
    }
}

/// A worker that sends `api.test` to this machine, where `app` answers.
async fn worker_for(
    app: Router,
) -> Result<(DefaultWorkerStepExecutor, u16, JoinHandle<()>), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let worker = DefaultWorkerStepExecutor {
        ssrf_policy: SsrfPolicy {
            allowlist: vec![AllowlistEntry::ExactHost("api.test".to_string())],
            ..SsrfPolicy::default()
        },
        fixed_ips: Some(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
    };
    Ok((worker, port, server))
}

async fn refusal(worker: &DefaultWorkerStepExecutor, payload: Value) -> String {
    let result = worker.execute_http_step(&http_step(payload)).await;
    match (result.success, result.error_message) {
        (false, Some(reason)) if result.output.is_empty() => reason,
        _ => format!("not refused: {}", result.output),
    }
}

#[tokio::test]
async fn a_step_without_a_usable_url_says_so_in_nodes_words() -> TestResult {
    let worker = DefaultWorkerStepExecutor::default();
    for payload in [json!({}), json!({ "url": "" }), json!({ "url": 7 })] {
        assert_eq!(
            refusal(&worker, payload).await,
            "Runbook HTTP step URL is required."
        );
    }
    assert_eq!(
        refusal(&worker, json!({ "url": "not a url" })).await,
        "Invalid runbook http step URL: not a url"
    );
    assert_eq!(
        refusal(&worker, json!({ "url": "ftp://files.example.com/a" })).await,
        "Runbook HTTP step URL must use http or https (got ftp)."
    );
    assert_eq!(
        refusal(&worker, json!({ "url": "mailto:ops@example.com" })).await,
        "Runbook HTTP step URL must use http or https (got mailto)."
    );
    Ok(())
}

#[tokio::test]
async fn a_host_that_does_not_resolve_says_as_much_as_the_install_allows() -> TestResult {
    // Where private networks are blocked (SaaS), the reason is not told, so
    // the answer cannot be used to map internal names.
    let saas = DefaultWorkerStepExecutor::default();
    assert_eq!(
        refusal(&saas, json!({ "url": "http://NoSuch-Host.invalid/x" })).await,
        "Runbook HTTP step host nosuch-host.invalid could not be reached."
    );
    // Self-hosted, whoever writes the step runs the network: the reason is told.
    let self_hosted = DefaultWorkerStepExecutor {
        ssrf_policy: SsrfPolicy {
            allow_private_networks: true,
            ..SsrfPolicy::default()
        },
        fixed_ips: None,
    };
    let reason = refusal(
        &self_hosted,
        json!({ "url": "https://nosuch-host.invalid/" }),
    )
    .await;
    assert!(
        reason.starts_with("Could not resolve runbook http step host nosuch-host.invalid: "),
        "{reason}"
    );
    // An opaque policy tells nothing either.
    let opaque = DefaultWorkerStepExecutor {
        ssrf_policy: SsrfPolicy {
            allow_private_networks: true,
            opaque_errors: true,
            ..SsrfPolicy::default()
        },
        fixed_ips: None,
    };
    assert_eq!(
        refusal(&opaque, json!({ "url": "https://nosuch-host.invalid/" })).await,
        "Runbook HTTP step host nosuch-host.invalid could not be reached."
    );
    Ok(())
}

#[tokio::test]
async fn an_address_is_checked_as_written_brackets_and_all() -> TestResult {
    // An IPv6 address is an address, not a name to look up: the guard
    // refuses the loopback address itself.
    let worker = DefaultWorkerStepExecutor::default();
    let reason = refusal(&worker, json!({ "url": "http://[::1]:9/x" })).await;
    assert!(reason.contains("::1"), "{reason}");
    assert!(!reason.contains("resolve"), "{reason}");
    let reason = refusal(&worker, json!({ "url": "http://169.254.169.254/latest" })).await;
    assert!(reason.contains("169.254.169.254"), "{reason}");
    Ok(())
}

#[tokio::test]
async fn the_method_is_sent_as_axios_sends_it() -> Result<(), Box<dyn std::error::Error>> {
    let (worker, port, server) =
        worker_for(Router::new().route("/only-get", get(|| async { "got it" }))).await?;
    // Upper-cased: a server that answers GET answers "get".
    let result = worker
        .execute_http_step(&http_step(json!({
            "url": format!("http://api.test:{port}/only-get"),
            "method": "get",
        })))
        .await;
    server.abort();
    assert!(result.success, "{result:?}");
    assert!(
        result.output.ends_with("\nBody: got it"),
        "{}",
        result.output
    );
    // A method that is no HTTP token is refused as Node refuses it.
    assert_eq!(
        refusal(
            &worker,
            json!({ "url": format!("http://api.test:{port}/only-get"), "method": "ge t" })
        )
        .await,
        "Method must be a valid HTTP token [\"GE T\"]"
    );
    Ok(())
}

/// Runs a runbook of one HTTP step through `worker` and returns the run's
/// status, its failure reason and the step as it was recorded.
async fn run_http_step(
    worker: DefaultWorkerStepExecutor,
    payload: Value,
) -> Result<
    (
        RunbookExecutionStatus,
        Option<String>,
        RunbookStepExecutionState,
    ),
    Box<dyn std::error::Error>,
> {
    let engine =
        RunbookExecutionEngine::new(Arc::new(InMemoryRunbookQueue::new()), Arc::new(worker));
    let project_id = Uuid::new_v4();
    let runbook_id = Uuid::new_v4();
    engine.upsert_runbook(Runbook {
        id: runbook_id,
        project_id,
        name: "HTTP".to_string(),
        is_enabled: true,
        is_webhook_enabled: false,
        webhook_secret_key: None,
        steps: vec![http_step(payload)],
        next_scheduled_run_at: None,
        schedule_interval_secs: None,
    });
    let now = Utc::now();
    let execution = engine
        .start_execution(
            StartRunbookRequest {
                runbook_id,
                project_id,
                trigger_type: RunbookTriggerType::Manual,
                trigger_details: None,
                inputs_body: None,
                raw_body_len: None,
                incident_id: None,
                alert_id: None,
                scheduled_maintenance_id: None,
                triggered_by_user_id: None,
            },
            now,
        )
        .await?;
    let done = engine.run_execution(execution.id, now).await?;
    let step = done.step_executions[0].clone();
    Ok((done.status, done.status_message, step))
}

fn answers() -> Router {
    Router::new()
        .route(
            "/moved",
            get(|| async { (StatusCode::FOUND, [(header::LOCATION, "/elsewhere")], "") }),
        )
        .route(
            "/boom",
            get(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "boom") }),
        )
        .route(
            "/json",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "application/json")],
                    r#"{"status":"ok","count":2}"#,
                )
            }),
        )
        .route("/quoted", get(|| async { r#""just text""# }))
        .route(
            "/cookies",
            get(|| async {
                let mut headers = HeaderMap::new();
                headers.append(header::SET_COOKIE, "a=1".parse().map_err(|_| ())?);
                headers.append(header::SET_COOKIE, "b=2".parse().map_err(|_| ())?);
                headers.append("x-seen-by", "edge".parse().map_err(|_| ())?);
                headers.append("x-seen-by", "origin".parse().map_err(|_| ())?);
                headers.append(header::LOCATION, "/first".parse().map_err(|_| ())?);
                headers.append(header::LOCATION, "/second".parse().map_err(|_| ())?);
                headers.append(header::COOKIE, "c=3".parse().map_err(|_| ())?);
                headers.append(header::COOKIE, "d=4".parse().map_err(|_| ())?);
                Ok::<_, ()>((headers, "cookies"))
            }),
        )
        .route("/big", get(|| async { "x".repeat(60_000) }))
        .route("/huge", get(|| async { vec![b'y'; 10 * 1024 * 1024 + 1] }))
        .route(
            "/echo-type",
            post(|headers: HeaderMap| async move {
                headers
                    .get(header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("none")
                    .to_string()
                    .into_response()
            }),
        )
}

#[tokio::test]
async fn a_redirect_is_an_answer_and_a_server_error_keeps_its_response() -> TestResult {
    let (worker, port, server) = worker_for(answers()).await?;
    // 2xx and 3xx succeed; a redirect is recorded, never followed.
    let (status, _, step) = run_http_step(
        worker.clone_for_test(),
        json!({ "url": format!("http://api.test:{port}/moved") }),
    )
    .await?;
    assert_eq!(status, RunbookExecutionStatus::Completed);
    let output = step.output.unwrap_or_default();
    assert!(
        output.starts_with("Status: 302 Found\nHeaders: {\n"),
        "{output}"
    );
    assert!(output.contains("\"location\": \"/elsewhere\""), "{output}");

    // Anything else fails the step with "HTTP <status>", and the response
    // is kept for whoever reads the run.
    let (status, _, step) = run_http_step(
        worker.clone_for_test(),
        json!({ "url": format!("http://api.test:{port}/boom") }),
    )
    .await?;
    server.abort();
    assert_eq!(status, RunbookExecutionStatus::Failed);
    assert_eq!(step.status, RunbookStepExecutionStatus::Failed);
    assert_eq!(step.error_message.as_deref(), Some("HTTP 500"));
    let output = step.output.unwrap_or_default();
    assert!(
        output.starts_with("Status: 500 Internal Server Error\nHeaders: {"),
        "{output}"
    );
    assert!(output.ends_with("\nBody: boom"), "{output}");
    Ok(())
}

#[tokio::test]
async fn the_output_reads_as_node_writes_it() -> TestResult {
    let (worker, port, server) = worker_for(answers()).await?;
    // A JSON answer is shown parsed and laid out, as axios hands it over.
    let (_, _, step) = run_http_step(
        worker.clone_for_test(),
        json!({ "url": format!("http://api.test:{port}/json") }),
    )
    .await?;
    let output = step.output.unwrap_or_default();
    assert!(
        output.contains("\n  \"content-type\": \"application/json\""),
        "{output}"
    );
    assert!(
        output.ends_with("\nBody: {\n  \"count\": 2,\n  \"status\": \"ok\"\n}"),
        "{output}"
    );
    // A JSON string is the text it holds.
    let (_, _, step) = run_http_step(
        worker.clone_for_test(),
        json!({ "url": format!("http://api.test:{port}/quoted") }),
    )
    .await?;
    let output = step.output.unwrap_or_default();
    assert!(output.ends_with("\nBody: just text"), "{output}");
    // Repeated headers as Node's http module reads them: cookies to be set
    // are a list, a repeated location keeps the first, cookies are joined
    // with "; " and anything else with ", ".
    let (_, _, step) = run_http_step(
        worker.clone_for_test(),
        json!({ "url": format!("http://api.test:{port}/cookies") }),
    )
    .await?;
    let output = step.output.unwrap_or_default();
    assert!(
        output.contains("  \"set-cookie\": [\n    \"a=1\",\n    \"b=2\"\n  ]"),
        "{output}"
    );
    assert!(
        output.contains("  \"x-seen-by\": \"edge, origin\""),
        "{output}"
    );
    assert!(output.contains("  \"location\": \"/first\""), "{output}");
    assert!(output.contains("  \"cookie\": \"c=3; d=4\""), "{output}");
    // The output keeps its first 50 000 bytes.
    let (status, _, step) = run_http_step(
        worker.clone_for_test(),
        json!({ "url": format!("http://api.test:{port}/big") }),
    )
    .await?;
    assert_eq!(status, RunbookExecutionStatus::Completed);
    let output = step.output.unwrap_or_default();
    assert!(
        output.ends_with("\n... [output truncated]"),
        "{}",
        output.len()
    );
    assert_eq!(output.len(), 50_000 + "\n... [output truncated]".len());
    // An answer over 10 MB is not read.
    let (status, _, step) = run_http_step(
        worker.clone_for_test(),
        json!({ "url": format!("http://api.test:{port}/huge") }),
    )
    .await?;
    server.abort();
    assert_eq!(status, RunbookExecutionStatus::Failed);
    assert_eq!(
        step.error_message.as_deref(),
        Some("The answer was larger than 10\u{a0}MB, so it was not read.")
    );
    assert_eq!(step.output.as_deref(), Some(""));
    Ok(())
}

#[tokio::test]
async fn a_json_body_is_sent_as_json() -> TestResult {
    let (worker, port, server) = worker_for(answers()).await?;
    let url = format!("http://api.test:{port}/echo-type");
    let (_, _, step) = run_http_step(
        worker.clone_for_test(),
        json!({ "url": url, "method": "POST", "body": "{\"restart\": true}" }),
    )
    .await?;
    assert!(
        step.output
            .unwrap_or_default()
            .ends_with("\nBody: application/json"),
        "a JSON object goes as application/json"
    );
    let (_, _, step) = run_http_step(
        worker.clone_for_test(),
        json!({ "url": url, "method": "POST", "body": "[1, 2]" }),
    )
    .await?;
    assert!(step
        .output
        .unwrap_or_default()
        .ends_with("\nBody: application/json"));
    // A content type the step names wins.
    let (_, _, step) = run_http_step(
        worker.clone_for_test(),
        json!({
            "url": url,
            "method": "POST",
            "body": "{}",
            "headers": { "Content-Type": "application/merge-patch+json" },
        }),
    )
    .await?;
    assert!(step
        .output
        .unwrap_or_default()
        .ends_with("\nBody: application/merge-patch+json"));
    // Text that is no JSON object goes as it is.
    let (_, _, step) = run_http_step(
        worker.clone_for_test(),
        json!({ "url": url, "method": "POST", "body": "restart=1" }),
    )
    .await?;
    server.abort();
    assert!(step.output.unwrap_or_default().ends_with("\nBody: none"));
    Ok(())
}

trait CloneForTest {
    fn clone_for_test(&self) -> DefaultWorkerStepExecutor;
}

impl CloneForTest for DefaultWorkerStepExecutor {
    fn clone_for_test(&self) -> DefaultWorkerStepExecutor {
        DefaultWorkerStepExecutor {
            ssrf_policy: self.ssrf_policy.clone(),
            fixed_ips: self.fixed_ips.clone(),
        }
    }
}

#[tokio::test]
async fn an_answer_without_headers_shows_an_empty_list() -> TestResult {
    // A bare answer, as some appliances send: no headers at all.
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let server = tokio::spawn(async move {
        if let Ok((mut socket, _)) = listener.accept().await {
            use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
            let mut request = [0u8; 1024];
            let _ = socket.read(&mut request).await;
            let _ = socket.write_all(b"HTTP/1.1 204 No Content\r\n\r\n").await;
        }
    });
    let worker = DefaultWorkerStepExecutor {
        ssrf_policy: SsrfPolicy {
            allowlist: vec![AllowlistEntry::ExactHost("bare.test".to_string())],
            ..SsrfPolicy::default()
        },
        fixed_ips: Some(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
    };
    let result = worker
        .execute_http_step(&http_step(
            json!({ "url": format!("http://bare.test:{port}/") }),
        ))
        .await;
    server.abort();
    assert!(result.success, "{result:?}");
    assert_eq!(result.output, "Status: 204 No Content\nHeaders: {}\nBody: ");
    Ok(())
}

#[tokio::test]
async fn the_steps_headers_go_as_axios_sends_them() -> TestResult {
    let names = [
        "x-team", "x-count", "x-on", "x-off", "x-none", "x-list", "x-thing",
    ];
    let app = Router::new().route(
        "/headers",
        get(move |headers: HeaderMap| async move {
            let seen: Vec<String> = names
                .iter()
                .map(|name| {
                    let values: Vec<&str> = headers
                        .get_all(*name)
                        .iter()
                        .filter_map(|value| value.to_str().ok())
                        .collect();
                    format!("{name}={}", values.join("+"))
                })
                .collect();
            seen.join(" ")
        }),
    );
    let (mut worker, port, server) = worker_for(app).await?;
    // Not pinned to an address: the host's name is looked up.
    worker.fixed_ips = None;
    worker.ssrf_policy.allowlist = vec![AllowlistEntry::ExactHost("localhost".to_string())];
    let url = format!("http://localhost:{port}/headers");
    let result = worker
        .execute_http_step(&http_step(json!({
            "url": url,
            "headers": {
                "X-Team": "sre",
                "x-count": 3,
                "x-on": true,
                "x-off": false,
                "x-none": null,
                "x-list": ["a", 2],
                "x-thing": { "k": "v" },
            },
        })))
        .await;
    // Text as written, a number or true as its text, a list as one line per
    // item, an object as JavaScript writes one; null and false are left out.
    assert!(result.success, "{result:?}");
    assert!(
        result.output.ends_with(
            "\nBody: x-team=sre x-count=3 x-on=true x-off= x-none= x-list=a+2 x-thing=[object Object]"
        ),
        "{}",
        result.output
    );
    // A name or a value Node's http module will not send fails the step.
    assert_eq!(
        refusal(
            &worker,
            json!({ "url": url, "headers": { "bad name": "x" } })
        )
        .await,
        "Header name must be a valid HTTP token [\"bad name\"]"
    );
    assert_eq!(
        refusal(
            &worker,
            json!({ "url": url, "headers": { "x-split": "a\r\nb" } })
        )
        .await,
        "Invalid character in header content [\"x-split\"]"
    );
    server.abort();
    Ok(())
}
