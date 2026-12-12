//! The HTTP request step against Node's `runHttpStep`
//! (`packages/App/FeatureSet/Runbook/Services/StepExecutors.ts`) and the
//! egress guard it sends through
//! (`packages/Common/Server/Utils/DataSource/EgressGuard.ts`, label
//! "Runbook HTTP step").

use axum::{routing::get, Router};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_runbook::{DefaultWorkerStepExecutor, RunbookStep, RunbookStepType, WorkerStepExecutor};
use serde_json::{json, Value};
use std::net::{IpAddr, Ipv4Addr};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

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
    match worker.execute_http_step(&http_step(payload)).await {
        Ok(output) => format!("not refused: {output}"),
        Err(reason) => reason,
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
    let output = worker
        .execute_http_step(&http_step(json!({
            "url": format!("http://api.test:{port}/only-get"),
            "method": "get",
        })))
        .await;
    server.abort();
    let output = output?;
    assert!(output.contains("got it"), "{output}");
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
