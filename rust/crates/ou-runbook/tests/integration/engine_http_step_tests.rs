//! The HTTP request step against Node's `runHttpStep`
//! (`packages/App/FeatureSet/Runbook/Services/StepExecutors.ts`) and the
//! egress guard it sends through
//! (`packages/Common/Server/Utils/DataSource/EgressGuard.ts`, label
//! "Runbook HTTP step").

use axum::{
    http::{header, HeaderMap, StatusCode},
    routing::{get, post},
    Router,
};
use chrono::Utc;
#[cfg(target_os = "linux")]
use ou_config::js_json;
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_runbook::engine::MAX_STEP_OUTPUT_BYTES;
use ou_runbook::{
    DefaultWorkerStepExecutor, InMemoryRunbookQueue, PgRunbookStore, Runbook,
    RunbookExecutionEngine, RunbookExecutionStatus, RunbookStep, RunbookStepExecutionState,
    RunbookStepExecutionStatus, RunbookStepType, RunbookTriggerType, RunbookVariableRecord,
    StartRunbookRequest, WorkerStepExecutor, HTTP_STEP_VARIABLES_OUTSIDE_RUN_MESSAGE,
};
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair};
use rustls::pki_types::PrivateKeyDer;
use serde_json::{json, Value};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn http_step(payload: Value) -> RunbookStep {
    RunbookStep {
        id: "http".to_string(),
        name: "Call the API".to_string(),
        step_type: RunbookStepType::HttpRequest.into(),
        script: String::new(),
        payload,
        runner_id: None,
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
        ..DefaultWorkerStepExecutor::default()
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
        ..DefaultWorkerStepExecutor::default()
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
        ..DefaultWorkerStepExecutor::default()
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
    assert_eq!(
        refusal(&worker, json!({ "url": "http://[::1]:9/x" })).await,
        "Runbook HTTP step host ::1 is not allowed: loopback address."
    );
    assert_eq!(
        refusal(&worker, json!({ "url": "http://169.254.169.254/latest" })).await,
        "Runbook HTTP step host 169.254.169.254 is not allowed: link-local address (cloud metadata range)."
    );
    Ok(())
}

#[tokio::test]
async fn a_host_whose_address_is_refused_says_as_much_as_the_install_allows() -> TestResult {
    let worker = |allow_private_networks: bool, address: [u8; 4]| DefaultWorkerStepExecutor {
        ssrf_policy: SsrfPolicy {
            allow_private_networks,
            ..SsrfPolicy::default()
        },
        fixed_ips: Some(vec![
            IpAddr::from([93, 184, 216, 34]),
            IpAddr::from(address),
        ]),
        ..DefaultWorkerStepExecutor::default()
    };
    let step = json!({ "url": "https://db.example.com/?password=secret" });
    // Where private networks are blocked, the answer tells no more than for a name nobody has.
    assert_eq!(
        refusal(&worker(false, [10, 0, 0, 5]), step.clone()).await,
        "Runbook HTTP step host db.example.com could not be reached."
    );
    assert_eq!(
        refusal(&worker(true, [127, 0, 0, 1]), step).await,
        "Runbook HTTP step host db.example.com resolves to 127.0.0.1, which is not allowed: loopback address."
    );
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
        output.ends_with("\nBody: {\n  \"status\": \"ok\",\n  \"count\": 2\n}"),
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

/// The layout of an answer can take a thousand times the memory of the answer, each value behind
/// two spaces for every list around it: 20 MB of these 40 KB, of which the output keeps 50 KB.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn an_answer_is_laid_out_no_further_than_its_output_needs() -> TestResult {
    let (lists, zeros) = ("[".repeat(500), "0,".repeat(20_000));
    let answer = format!("{lists}{zeros}0{}", "]".repeat(500));
    let sent = answer.clone();
    // What the first step takes, whatever it is answered, is not what is measured.
    let (worker, port, server) = worker_for(answers()).await?;
    let step = json!({ "url": format!("http://api.test:{port}/json") });
    run_http_step(worker, step).await?;
    server.abort();
    let app = Router::new().route("/deep", get(move || async move { sent }));
    let (worker, port, server) = worker_for(app).await?;
    let step = json!({ "url": format!("http://api.test:{port}/deep") });
    ou_testkit::forget_most_memory()?;
    let before = ou_testkit::most_memory_kb()?;
    let (status, _, step) = run_http_step(worker, step).await?;
    let took = ou_testkit::most_memory_kb()? - before;
    server.abort();
    assert_eq!(status, RunbookExecutionStatus::Completed);
    let output = step.output.unwrap_or_default();
    let (head, body) = output.split_once("\nBody: ").ok_or("no body")?;
    let laid_out = js_json::stringify_indented(&js_json::parse(&answer).ok_or("no JSON")?);
    let kept = &laid_out[..MAX_STEP_OUTPUT_BYTES - head.len() - "\nBody: ".len()];
    assert_eq!(body, format!("{kept}\n... [output truncated]"));
    assert!(took < 20_000, "the step took {took} kB");
    Ok(())
}

/// What the request `step` sends says of who asks, what it reads and what its body is: the lines
/// of these headers as they come over the socket.
async fn asked_as(mut step: Value) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let head = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await?;
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(socket.read_u8().await?);
        }
        socket.write_all(b"HTTP/1.1 204 No Content\r\n\r\n").await?;
        // The rest of the request, until the step has its answer.
        let _ = tokio::io::copy(&mut socket, &mut tokio::io::sink()).await;
        std::io::Result::Ok(String::from_utf8_lossy(&head).into_owned())
    });
    let worker = DefaultWorkerStepExecutor {
        ssrf_policy: SsrfPolicy {
            allowlist: vec![AllowlistEntry::ExactHost("api.test".to_string())],
            ..SsrfPolicy::default()
        },
        fixed_ips: Some(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
        app_version: "18.8.0".to_string(),
    };
    step["url"] = json!(format!("http://api.test:{port}/"));
    let result = worker.execute_http_step(&http_step(step)).await;
    assert!(result.success, "{result:?}");
    let mut lines: Vec<String> = head
        .await??
        .lines()
        .filter(|line| {
            let name = line.split(':').next().unwrap_or_default();
            ["accept", "content-type", "user-agent"].contains(&name.to_lowercase().as_str())
        })
        .map(str::to_string)
        .collect();
    lines.sort();
    Ok(lines)
}

/// #17044: a server that refuses who does not say who asks, or reads a form only when it is
/// called one, takes the step's call as it took Node's.
#[tokio::test]
async fn a_step_says_who_asks_what_it_reads_and_what_its_body_is() -> TestResult {
    let accept = "accept: application/json, text/plain, */*";
    let user_agent = "user-agent: OneUptime/18.8.0 (+https://oneuptime.com)";
    let json = Some("content-type: application/json");
    let form = Some("content-type: application/x-www-form-urlencoded");
    for (step, content_type) in [
        (json!({ "method": "GET" }), None),
        (
            json!({ "method": "POST", "body": "{\"restart\": true}" }),
            json,
        ),
        (json!({ "method": "put", "body": "[1, 2]" }), json),
        (json!({ "method": "DELETE", "body": "{\"id\": 1}" }), json),
        (json!({ "method": "POST", "body": "a=1&b=2" }), form),
        (json!({ "method": "PATCH", "body": "plain text" }), form),
        (json!({ "method": "PUT", "body": "\"a=1\"" }), form),
    ] {
        let expected: Vec<&str> = [Some(accept), content_type, Some(user_agent)]
            .into_iter()
            .flatten()
            .collect();
        assert_eq!(asked_as(step.clone()).await?, expected, "{step}");
    }
    Ok(())
}

#[tokio::test]
async fn a_header_a_step_names_wins_whatever_its_case() -> TestResult {
    let named = json!({
        "ACCEPT": "text/csv", "Content-type": "text/plain", "user-AGENT": "acme-bot/2.1",
    });
    let expected = [
        "accept: text/csv",
        "content-type: text/plain",
        "user-agent: acme-bot/2.1",
    ];
    for body in ["a=1", "{}"] {
        let step = json!({ "method": "POST", "body": body, "headers": named });
        assert_eq!(asked_as(step).await?, expected);
        let step = json!({ "method": "POST", "body": body, "headersJson": named.to_string() });
        assert_eq!(asked_as(step).await?, expected);
    }
    // One it takes away stays away; the client itself then says that it reads anything.
    let named = json!({ "accept": null, "Content-Type": false, "User-Agent": null });
    let step = json!({ "method": "POST", "body": "a=1", "headers": named });
    assert_eq!(asked_as(step).await?, ["accept: */*"]);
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
            ..DefaultWorkerStepExecutor::default()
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
        ..DefaultWorkerStepExecutor::default()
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
    // A name Node's http module will not send fails the step; values with line breaks or
    // Latin-1 accents are cleaned and sent as axios does (#21665).
    assert_eq!(
        refusal(
            &worker,
            json!({ "url": url, "headers": { "bad name": "x" } })
        )
        .await,
        "Header name must be a valid HTTP token [\"bad name\"]"
    );
    let cleaned = worker
        .execute_http_step(&http_step(json!({
            "url": url,
            "headers": { "x-team": "a\r\nb", "  x-accent  ": "h\u{e9}" },
        })))
        .await;
    assert!(cleaned.success, "{cleaned:?}");
    assert!(
        cleaned.output.contains("x-team=ab"),
        "expected cleaned header value, got {}",
        cleaned.output
    );
    server.abort();
    Ok(())
}

/// Regression tests for #21664 and #21665:
/// - Empty POST/PUT/PATCH sends `Content-Length: 0` (passes 411-enforcing servers).
/// - `Content-Type: application/x-www-form-urlencoded` encodes a JSON object body as form fields.
/// - JSON body with runbook variables and JSON response bodies preserve key order and integer numbers.
#[tokio::test]
async fn http_step_form_encoding_content_length_zero_and_json_key_order(
) -> Result<(), Box<dyn std::error::Error>> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let seen = Arc::new(std::sync::Mutex::new(Vec::<(String, String, String)>::new()));
    let seen_srv = Arc::clone(&seen);
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let seen_req = Arc::clone(&seen_srv);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let raw = String::from_utf8_lossy(&buf[..n]).to_string();
                let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
                let first_line = head.lines().next().unwrap_or("").to_string();
                if let Ok(mut guard) = seen_req.lock() {
                    guard.push((
                        first_line.clone(),
                        head.to_ascii_lowercase(),
                        body.to_string(),
                    ));
                }
                let reply_body = r#"{"n":1,"f":2,"e":3}"#;
                let has_len_zero = head.to_ascii_lowercase().contains("\r\ncontent-length: 0");
                let reply = if first_line.contains("/require-len") && !has_len_zero {
                    "HTTP/1.1 411 Length Required\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_string()
                } else {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply_body}",
                        reply_body.len()
                    )
                };
                let _ = stream.write_all(reply.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });

    let worker = DefaultWorkerStepExecutor {
        ssrf_policy: SsrfPolicy {
            allowlist: vec![AllowlistEntry::ExactHost("hook.test".to_string())],
            ..SsrfPolicy::default()
        },
        fixed_ips: Some(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
        app_version: "18.8.0".to_string(),
    };

    // 1. Empty POST sends Content-Length: 0 to a 411-enforcing endpoint.
    let empty_post = worker
        .execute_http_step(&http_step(json!({
            "url": format!("http://hook.test:{port}/require-len"),
            "method": "POST",
        })))
        .await;
    assert!(empty_post.success, "{empty_post:?}");
    // JSON response preserves server key order: n, f, e (not alphabetical e, f, n).
    let pos_n = empty_post.output.find("\"n\"");
    let pos_f = empty_post.output.find("\"f\"");
    let pos_e = empty_post.output.find("\"e\"");
    assert!(
        pos_n.is_some() && pos_n < pos_f && pos_f < pos_e,
        "expected response key order n, f, e in {}",
        empty_post.output
    );

    // 2. Form-urlencoded JSON body is encoded as `a=1&b=x+y`.
    let form_post = worker
        .execute_http_step(&http_step(json!({
            "url": format!("http://hook.test:{port}/form"),
            "method": "POST",
            "headersJson": r#"{"Content-Type":"application/x-www-form-urlencoded"}"#,
            "body": r#"{"a":1,"b":"x y"}"#,
        })))
        .await;
    assert!(form_post.success, "{form_post:?}");

    // 3. Variable substitution in JSON body preserves author key order and `1e3` -> `1000`.
    let project_id = Uuid::new_v4();
    let var = RunbookVariableRecord {
        id: Uuid::new_v4(),
        project_id,
        runbook_id: None,
        name: "HOST".to_string(),
        is_secret: false,
        value: Some("db01".to_string()),
        secret_value: None,
        is_available_to_global_runners: false,
        allow_all_project_runners: false,
        runner_ids: Vec::new(),
    };
    let (status, _, _) = run_http_step_with_variables(
        worker,
        json!({
            "url": format!("http://hook.test:{port}/vars"),
            "method": "POST",
            "headersJson": r#"{"Content-Type":"application/json"}"#,
            "body": r#"{"find":"users","filter":{"z":1e3,"host":"{{global.variables.HOST}}","b":2}}"#,
        }),
        vec![var],
    )
    .await?;
    assert_eq!(status, RunbookExecutionStatus::Completed);

    let recorded = seen.lock().map(|g| g.clone()).unwrap_or_default();
    assert!(
        recorded
            .iter()
            .any(|(line, _, body)| line.contains("/form") && body == "a=1&b=x+y"),
        "expected form-encoded body, got {recorded:?}"
    );
    assert!(
        recorded.iter().any(|(line, _, body)| {
            line.contains("/vars")
                && body == r#"{"find":"users","filter":{"z":1000,"host":"db01","b":2}}"#
        }),
        "expected key-order-preserving JSON body with 1000, got {recorded:?}"
    );
    server.abort();
    Ok(())
}

/// Runs a single HTTP step in an engine seeded with `variables`.
async fn run_http_step_with_variables(
    worker: DefaultWorkerStepExecutor,
    payload: Value,
    variables: Vec<RunbookVariableRecord>,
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
    let project_id = variables
        .first()
        .map(|v| v.project_id)
        .unwrap_or_else(Uuid::new_v4);
    let runbook_id = variables
        .iter()
        .find_map(|v| v.runbook_id)
        .unwrap_or_else(Uuid::new_v4);
    for var in variables {
        engine.upsert_runbook_variable(var);
    }
    engine.upsert_runbook(Runbook {
        id: runbook_id,
        project_id,
        name: "HTTP with Variables".to_string(),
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

/// A long secret that an answer holds again and again leaves so little of the answer once it is
/// hidden that the place shows up to which the answer was read.
#[tokio::test]
async fn a_secret_at_the_cut_of_a_long_answer_is_hidden() -> TestResult {
    let secret: String = (0..1_000).map(|n| format!("{n:05}")).collect();
    let app = Router::new().route(
        "/echo",
        post(|body: String| async move { body.repeat(250) }),
    );
    let (worker, port, server) = worker_for(app).await?;
    let (status, _, step) = run_http_step_with_variables(
        worker,
        json!({
            "url": format!("http://api.test:{port}/echo"),
            "method": "POST",
            "body": "{{global.variables.LONG_KEY}}",
        }),
        vec![RunbookVariableRecord {
            id: Uuid::new_v4(),
            project_id: Uuid::new_v4(),
            runbook_id: None,
            name: "LONG_KEY".to_string(),
            is_secret: true,
            value: None,
            secret_value: Some(secret),
            is_available_to_global_runners: false,
            allow_all_project_runners: false,
            runner_ids: Vec::new(),
        }],
    )
    .await?;
    server.abort();
    assert_eq!(status, RunbookExecutionStatus::Completed, "{step:?}");
    let output = step.output.unwrap_or_default();
    let (_, body) = output.split_once("\nBody: ").ok_or("no body")?;
    // 1 MiB of it holds the secret 209 times, and the beginning of one more.
    let hidden = "[REDACTED]".repeat(209);
    assert_eq!(body, format!("{hidden}\n... [output truncated]"));
    Ok(())
}

#[tokio::test]
async fn http_step_resolves_variables_redacts_secrets_and_fails_closed_on_missing() -> TestResult {
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_echo = Arc::clone(&hits);
    let hits_boundary = Arc::clone(&hits);
    let secret = "super-secret/token+1=2";
    let encoded_secret = "super-secret%2Ftoken%2B1%3D2";

    let app = Router::new()
        .route(
            "/v1/deploy",
            post(move |headers: HeaderMap, body: String| {
                let hits = Arc::clone(&hits_echo);
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    let auth = headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_string();
                    let mut resp_headers = HeaderMap::new();
                    if let Ok(val) = header::HeaderValue::from_str(&auth) {
                        resp_headers.insert("x-echo-auth", val);
                    }
                    let resp_body = json!({
                        "receivedAuth": auth,
                        "receivedBody": body,
                        "encodedEcho": format!("https://api.test/callback?token={encoded_secret}"),
                    })
                    .to_string();
                    (resp_headers, resp_body)
                }
            }),
        )
        .route(
            "/boundary",
            get(move || {
                let hits = Arc::clone(&hits_boundary);
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    // Place the secret right across the 50,000-byte truncation boundary.
                    let prefix_len = MAX_STEP_OUTPUT_BYTES.saturating_sub(150);
                    format!("{}--{secret}--tail", "a".repeat(prefix_len))
                }
            }),
        );

    let (worker, port, server) = worker_for(app).await?;
    let project_id = Uuid::new_v4();
    let runbook_id = Uuid::new_v4();
    let vars = vec![
        RunbookVariableRecord {
            id: Uuid::new_v4(),
            project_id,
            runbook_id: None,
            name: "API_HOST".to_string(),
            is_secret: false,
            value: Some(format!("http://api.test:{port}")),
            secret_value: None,
            is_available_to_global_runners: false,
            allow_all_project_runners: false,
            runner_ids: Vec::new(),
        },
        RunbookVariableRecord {
            id: Uuid::new_v4(),
            project_id,
            runbook_id: None,
            name: "API_TOKEN".to_string(),
            is_secret: true,
            value: None,
            secret_value: Some(secret.to_string()),
            is_available_to_global_runners: false,
            allow_all_project_runners: false,
            runner_ids: Vec::new(),
        },
        RunbookVariableRecord {
            id: Uuid::new_v4(),
            project_id,
            runbook_id: Some(runbook_id),
            name: "DEPLOY_PATH".to_string(),
            is_secret: false,
            value: Some("v1/deploy".to_string()),
            secret_value: None,
            is_available_to_global_runners: false,
            allow_all_project_runners: false,
            runner_ids: Vec::new(),
        },
        RunbookVariableRecord {
            id: Uuid::new_v4(),
            project_id,
            runbook_id: Some(runbook_id),
            name: "QUOTED_NOTE".to_string(),
            is_secret: false,
            value: Some("line1\n\"quoted\"".to_string()),
            secret_value: None,
            is_available_to_global_runners: false,
            allow_all_project_runners: false,
            runner_ids: Vec::new(),
        },
    ];

    // 1. Global + local variables resolve in URL, headersJson, and JSON body; echoed raw AND
    // percent-encoded secrets are redacted in BOTH response headers and body.
    let (status, _, step) = run_http_step_with_variables(
        worker.clone_for_test(),
        json!({
            "url": "{{global.variables.API_HOST}}/{{local.variables.DEPLOY_PATH}}",
            "method": "POST",
            "headersJson": r#"{"Authorization": "Bearer {{global.variables.API_TOKEN}}"}"#,
            "body": r#"{"token": "{{global.variables.API_TOKEN}}", "note": "{{local.variables.QUOTED_NOTE}}"}"#,
        }),
        vars.clone(),
    )
    .await?;
    assert_eq!(status, RunbookExecutionStatus::Completed, "{step:?}");
    let output = step.output.unwrap_or_default();
    assert!(output.contains("[REDACTED]"), "{output}");
    assert!(
        !output.contains(secret),
        "raw secret leaked in output: {output}"
    );
    assert!(
        !output.contains(encoded_secret),
        "percent-encoded secret leaked in output: {output}"
    );
    assert!(
        output.contains("line1") && output.contains("quoted"),
        "JSON variable substitution should preserve quotes/newlines cleanly: {output}"
    );

    // 2. Redaction runs BEFORE 50 KB truncation so a secret straddling the boundary cannot leak its prefix.
    let (status, _, boundary_step) = run_http_step_with_variables(
        worker.clone_for_test(),
        json!({
            "url": "{{global.variables.API_HOST}}/boundary",
            "headersJson": r#"{"X-Token": "{{global.variables.API_TOKEN}}"}"#,
        }),
        vars.clone(),
    )
    .await?;
    assert_eq!(
        status,
        RunbookExecutionStatus::Completed,
        "{boundary_step:?}"
    );
    let boundary_out = boundary_step.output.unwrap_or_default();
    assert!(boundary_out.contains("... [output truncated]"));
    assert!(
        !boundary_out.contains("super-secret"),
        "secret prefix leaked across truncation boundary"
    );

    // 3. Error messages also redact resolved secrets (e.g. invalid URL built from secret).
    let (status, _, err_step) = run_http_step_with_variables(
        worker.clone_for_test(),
        json!({
            "url": "not a url {{global.variables.API_TOKEN}}",
        }),
        vars.clone(),
    )
    .await?;
    assert_eq!(status, RunbookExecutionStatus::Failed);
    let err_msg = err_step.error_message.unwrap_or_default();
    assert!(err_msg.contains("[REDACTED]"), "{err_msg}");
    assert!(
        !err_msg.contains(secret),
        "secret leaked in error: {err_msg}"
    );

    // 4. Missing variable fails closed BEFORE sending any request.
    let hits_before_missing = hits.load(Ordering::SeqCst);
    let (status, _, missing_step) = run_http_step_with_variables(
        worker.clone_for_test(),
        json!({
            "url": "{{global.variables.API_HOST}}/v1/deploy",
            "headersJson": r#"{"Authorization": "Bearer {{global.variables.DOES_NOT_EXIST}}"}"#,
        }),
        vars,
    )
    .await?;
    assert_eq!(status, RunbookExecutionStatus::Failed);
    assert_eq!(hits.load(Ordering::SeqCst), hits_before_missing);
    assert!(
        missing_step
            .error_message
            .as_deref()
            .unwrap_or_default()
            .contains("DOES_NOT_EXIST"),
        "{missing_step:?}"
    );

    // 5. Invoking execute_http_step directly (outside a runbook run) with variables refuses cleanly.
    let outside = worker
        .execute_http_step(&http_step(json!({
            "url": "http://api.test/v1",
            "headersJson": r#"{"X-Key": "{{global.variables.API_TOKEN}}"}"#,
        })))
        .await;
    assert!(!outside.success);
    assert_eq!(
        outside.error_message.as_deref(),
        Some(HTTP_STEP_VARIABLES_OUTSIDE_RUN_MESSAGE)
    );

    server.abort();
    Ok(())
}

#[tokio::test]
async fn http_step_self_hosted_private_network_policy_allows_rfc1918_and_blocks_loopback_imds(
) -> TestResult {
    // Cloud/SaaS default (allow_private_networks: false) refuses RFC1918 private IPs.
    let saas_worker = DefaultWorkerStepExecutor::default();
    let saas_reason = refusal(&saas_worker, json!({ "url": "http://10.0.0.5/health" })).await;
    assert_eq!(
        saas_reason,
        "Runbook HTTP step host 10.0.0.5 is not allowed: private network address."
    );

    // Self-hosted (allow_private_networks: true) permits RFC1918 private IPs while STILL
    // unconditionally refusing loopback and cloud metadata (IMDS) addresses.
    let self_hosted_policy = SsrfPolicy {
        allow_private_networks: true,
        ..SsrfPolicy::default()
    };
    assert!(
        self_hosted_policy
            .validate_url_and_ips(
                "http://10.0.0.5/health",
                &[IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5))],
            )
            .is_ok(),
        "self-hosted SSRF policy must allow RFC1918 private networks"
    );

    let self_hosted_worker = DefaultWorkerStepExecutor {
        ssrf_policy: self_hosted_policy,
        fixed_ips: None,
        ..DefaultWorkerStepExecutor::default()
    };
    let loopback_reason = refusal(
        &self_hosted_worker,
        json!({ "url": "http://127.0.0.1:80/secret" }),
    )
    .await;
    assert!(loopback_reason.contains("127.0.0.1"), "{loopback_reason}");
    let imds_reason = refusal(
        &self_hosted_worker,
        json!({ "url": "http://169.254.169.254/latest/meta-data/" }),
    )
    .await;
    assert!(imds_reason.contains("169.254.169.254"), "{imds_reason}");
    Ok(())
}

fn test_ca_params(name: &str) -> Result<CertificateParams, rcgen::Error> {
    let mut params = CertificateParams::new(Vec::<String>::new())?;
    params.distinguished_name.push(DnType::CommonName, name);
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    Ok(params)
}

async fn serve_https_api_test(
) -> Result<(u16, String, String, JoinHandle<()>), Box<dyn std::error::Error>> {
    let root_ca =
        CertifiedIssuer::self_signed(test_ca_params("Runbook Private CA")?, KeyPair::generate()?)?;
    let other_ca = CertifiedIssuer::self_signed(test_ca_params("Other CA")?, KeyPair::generate()?)?;

    let leaf_key = KeyPair::generate()?;
    let leaf_cert =
        CertificateParams::new(vec!["api.test".to_string()])?.signed_by(&leaf_key, &root_ca)?;

    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let tls_config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(
            vec![leaf_cert.der().clone()],
            PrivateKeyDer::try_from(leaf_key.serialize_der())?,
        )?;
    let acceptor = TlsAcceptor::from(Arc::new(tls_config));

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let handle = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(mut tls_stream) = acceptor.accept(stream).await else {
                    return;
                };
                let mut buf = [0u8; 4096];
                let _ = tls_stream.read(&mut buf).await;
                let body = r#"{"tls":"verified"}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = tls_stream.write_all(resp.as_bytes()).await;
                let _ = tls_stream.shutdown().await;
            });
        }
    });
    Ok((port, root_ca.pem(), other_ca.pem(), handle))
}

#[tokio::test]
async fn http_step_honors_ca_certificate_variable_and_allow_self_signed() -> TestResult {
    let (port, ca_pem, other_ca_pem, server) = serve_https_api_test().await?;
    let url = format!("https://api.test:{port}/check");
    let worker = DefaultWorkerStepExecutor {
        ssrf_policy: SsrfPolicy {
            allowlist: vec![AllowlistEntry::ExactHost("api.test".to_string())],
            ..SsrfPolicy::default()
        },
        fixed_ips: Some(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
        ..DefaultWorkerStepExecutor::default()
    };

    // 1. Default TLS rejects the private-CA certificate.
    let res = worker
        .execute_http_step(&http_step(json!({ "url": url })))
        .await;
    assert!(!res.success, "private CA should fail without caCertificate");

    // 2. Inline caCertificate succeeds.
    let res = worker
        .execute_http_step(&http_step(json!({ "url": url, "caCertificate": ca_pem })))
        .await;
    assert!(res.success, "inline caCertificate should succeed: {res:?}");
    assert!(
        res.output.contains("\"tls\": \"verified\""),
        "{}",
        res.output
    );

    // 3. Unrelated caCertificate fails.
    let res = worker
        .execute_http_step(&http_step(
            json!({ "url": url, "caCertificate": other_ca_pem }),
        ))
        .await;
    assert!(!res.success, "unrelated CA should fail");

    // 4. caCertificate referencing {{global.variables.INTERNAL_CA}} resolves and succeeds.
    let project_id = Uuid::new_v4();
    let ca_var = RunbookVariableRecord {
        id: Uuid::new_v4(),
        project_id,
        runbook_id: None,
        name: "INTERNAL_CA".to_string(),
        is_secret: false,
        value: Some(ca_pem.clone()),
        secret_value: None,
        is_available_to_global_runners: false,
        allow_all_project_runners: false,
        runner_ids: Vec::new(),
    };
    let (status, _, step) = run_http_step_with_variables(
        worker.clone_for_test(),
        json!({ "url": url, "caCertificate": "{{global.variables.INTERNAL_CA}}" }),
        vec![ca_var],
    )
    .await?;
    assert_eq!(status, RunbookExecutionStatus::Completed, "{step:?}");

    // 5. Boolean allowSelfSignedCertificates: true succeeds AND ignores a missing caCertificate variable.
    let (status, _, step) = run_http_step_with_variables(
        worker.clone_for_test(),
        json!({
            "url": url,
            "allowSelfSignedCertificates": true,
            "caCertificate": "{{global.variables.DELETED_CA}}",
        }),
        Vec::new(),
    )
    .await?;
    assert_eq!(status, RunbookExecutionStatus::Completed, "{step:?}");

    // 6. String "true" does NOT skip TLS checks.
    let res = worker
        .execute_http_step(&http_step(json!({
            "url": url,
            "allowSelfSignedCertificates": "true",
        })))
        .await;
    assert!(
        !res.success,
        "string \"true\" must not disable TLS verification"
    );

    // 7. Private key in caCertificate (inline or via variable) is refused before sending.
    let key_pem = KeyPair::generate()?.serialize_pem();
    let inline_key_refusal =
        refusal(&worker, json!({ "url": url, "caCertificate": key_pem })).await;
    assert!(
        inline_key_refusal.contains("private key"),
        "{inline_key_refusal}"
    );

    let key_var = RunbookVariableRecord {
        id: Uuid::new_v4(),
        project_id,
        runbook_id: None,
        name: "BAD_CA".to_string(),
        is_secret: true,
        value: None,
        secret_value: Some(key_pem.clone()),
        is_available_to_global_runners: false,
        allow_all_project_runners: false,
        runner_ids: Vec::new(),
    };
    let (status, _, bad_var_step) = run_http_step_with_variables(
        worker.clone_for_test(),
        json!({ "url": url, "caCertificate": "{{global.variables.BAD_CA}}" }),
        vec![key_var],
    )
    .await?;
    assert_eq!(status, RunbookExecutionStatus::Failed);
    let var_err = bad_var_step.error_message.unwrap_or_default();
    assert!(
        var_err.contains("BAD_CA") && var_err.contains("private key"),
        "{var_err}"
    );
    assert!(
        !var_err.contains(&key_pem),
        "private key value must not leak"
    );

    server.abort();
    Ok(())
}

/// Regression for #21751 Part 3: an HTTP runbook step whose response body contains a NUL byte
/// (`a\0b`) replaces NUL with U+FFFD in `record_step_result`, persists cleanly to PostgreSQL,
/// and lets subsequent steps complete instead of leaving the run stuck Running.
#[tokio::test]
async fn http_step_with_nul_byte_in_body_persists_to_postgres_and_continues_run() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let runbook_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'RunbookNul', 'runbook-nul')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Runbook" ("_id", "version", "projectId", "name", "slug", "steps", "isEnabled")
           VALUES ($1, 1, $2, 'HTTP NUL Test', 'http-nul-test', '[]'::jsonb, true)"#,
    )
    .bind(runbook_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let app = Router::new()
        .route("/nul", get(|| async { (StatusCode::OK, b"a\0b".to_vec()) }))
        .route("/after", get(|| async { (StatusCode::OK, "done-after") }));
    let (worker, port, server) = worker_for(app).await?;
    let store = Arc::new(PgRunbookStore::new(pool.clone()));
    let queue = Arc::new(InMemoryRunbookQueue::new());
    let engine = RunbookExecutionEngine::new(queue, Arc::new(worker)).with_pg_store(store);

    let mut step1 = http_step(json!({ "url": format!("http://api.test:{port}/nul") }));
    step1.id = "nul-step".to_string();
    step1.name = "Fetch binary with NUL".to_string();
    step1.continue_on_error = true;

    let mut step2 = http_step(json!({ "url": format!("http://api.test:{port}/after") }));
    step2.id = "after-step".to_string();
    step2.name = "Follow-up step".to_string();

    let runbook = Runbook {
        id: runbook_id,
        project_id,
        name: "HTTP NUL Test".to_string(),
        is_enabled: true,
        is_webhook_enabled: false,
        webhook_secret_key: None,
        steps: vec![step1, step2],
        next_scheduled_run_at: None,
        schedule_interval_secs: None,
    };
    engine.upsert_runbook(runbook);

    let started = engine
        .start_execution(
            StartRunbookRequest {
                project_id,
                runbook_id,
                trigger_type: RunbookTriggerType::Manual,
                trigger_details: None,
                inputs_body: None,
                raw_body_len: None,
                incident_id: None,
                alert_id: None,
                scheduled_maintenance_id: None,
                triggered_by_user_id: None,
            },
            Utc::now(),
        )
        .await?;
    let finished = engine.run_execution(started.id, Utc::now()).await?;
    assert_eq!(finished.status, RunbookExecutionStatus::Completed);
    assert_eq!(finished.step_executions.len(), 2);
    assert_eq!(
        finished.step_executions[0].status,
        RunbookStepExecutionStatus::Completed
    );
    let step0_out = finished.step_executions[0].output.as_deref().unwrap_or("");
    assert!(
        step0_out.ends_with("\nBody: a\u{FFFD}b") && !step0_out.contains('\0'),
        "unexpected step 0 output: {step0_out:?}"
    );
    assert_eq!(
        finished.step_executions[1].status,
        RunbookStepExecutionStatus::Completed
    );
    let step1_out = finished.step_executions[1].output.as_deref().unwrap_or("");
    assert!(
        step1_out.ends_with("\nBody: done-after"),
        "unexpected step 1 output: {step1_out:?}"
    );

    // Verify PostgreSQL persisted the terminal Completed status and cleaned stepExecutions.
    let (db_status, db_steps): (String, Value) = sqlx::query_as(
        r#"SELECT "status", "stepExecutions" FROM "RunbookExecution" WHERE "_id" = $1"#,
    )
    .bind(started.id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(db_status, "Completed");
    let db_step0 = db_steps[0]["output"].as_str().unwrap_or("");
    let db_step1 = db_steps[1]["output"].as_str().unwrap_or("");
    assert!(
        db_step0.ends_with("\nBody: a\u{FFFD}b") && !db_step0.contains('\0'),
        "unexpected db step 0 output: {db_step0:?}"
    );
    assert!(
        db_step1.ends_with("\nBody: done-after"),
        "unexpected db step 1 output: {db_step1:?}"
    );

    server.abort();
    Ok(())
}
