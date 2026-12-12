//! The Runner's ingest client against Node's `AgentClient`
//! (`packages/Runner/Services/RunnerClient.ts`), talking to a recording server.

use axum::{
    extract::{Request, State},
    http::StatusCode,
    Json, Router,
};
use ou_config::EnvSource;
use ou_runbook::{
    JobHeartbeatOutcome, RunbookStepType, RunnerConfig, RunnerIngestClient, RunnerJobOrigin,
    RunnerJobResult,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Responder = Arc<dyn Fn(&str, &Value) -> (StatusCode, Value) + Send + Sync>;

/// Every request the server saw: its path and JSON body.
#[derive(Clone, Default)]
struct Calls(Arc<Mutex<Vec<(String, Value)>>>);

impl Calls {
    fn paths(&self) -> Vec<String> {
        self.0.lock().iter().map(|(path, _)| path.clone()).collect()
    }

    fn body_of(&self, path_suffix: &str) -> Option<Value> {
        self.0
            .lock()
            .iter()
            .find(|(path, _)| path.ends_with(path_suffix))
            .map(|(_, body)| body.clone())
    }
}

#[derive(Clone)]
struct ServerState {
    calls: Calls,
    responder: Responder,
}

async fn record(State(state): State<ServerState>, request: Request) -> (StatusCode, Json<Value>) {
    let path = request.uri().path().to_string();
    let bytes = axum::body::to_bytes(request.into_body(), usize::MAX)
        .await
        .unwrap_or_default();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let (status, answer) = (state.responder)(&path, &body);
    state.calls.0.lock().push((path, body));
    (status, Json(answer))
}

/// Starts a server answering every request with `responder`; returns its base URL.
async fn serve(responder: Responder) -> Result<(String, Calls), Box<dyn std::error::Error>> {
    let calls = Calls::default();
    let app = Router::new().fallback(record).with_state(ServerState {
        calls: calls.clone(),
        responder,
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{addr}"), calls))
}

fn ok_everything() -> Responder {
    Arc::new(|path: &str, _body: &Value| {
        let answer = if path.ends_with("/heartbeat") && !path.contains("/job/") {
            json!({"capabilities": {"canRunRunbooks": true, "canRunCodeFixTasks": false, "canRunAiCommands": false}})
        } else if path.ends_with("/claim-next-job") {
            json!({"job": null})
        } else {
            json!({"status": "ok", "accepted": true})
        };
        (StatusCode::OK, answer)
    })
}

fn result(success: bool) -> RunnerJobResult {
    RunnerJobResult {
        success,
        output: "out".to_string(),
        exit_code: Some(0),
        error_message: None,
    }
}

#[tokio::test]
async fn every_call_keeps_the_path_oneuptime_is_served_under() -> TestResult {
    let (base, calls) = serve(ok_everything()).await?;
    let job_id = Uuid::new_v4();
    for prefix in ["/oneuptime", "/oneuptime/"] {
        let client = RunnerIngestClient::new(&format!("{base}{prefix}"), Uuid::new_v4(), "key")?;
        client.heartbeat("1.0.0", json!({}), false).await?;
        client
            .claim_next_job(&[RunnerJobOrigin::Runbook], &[RunbookStepType::Bash], None)
            .await?;
        client.heartbeat_job(job_id, Duration::from_secs(5)).await?;
        client
            .submit_job_result(job_id, &result(true), None)
            .await?;
        client.disconnect().await?;
    }
    let once: Vec<String> = vec![
        "/oneuptime/runner-ingest/heartbeat".to_string(),
        "/oneuptime/runner-ingest/claim-next-job".to_string(),
        format!("/oneuptime/runner-ingest/job/{job_id}/heartbeat"),
        format!("/oneuptime/runner-ingest/job/{job_id}/result"),
        "/oneuptime/runner-ingest/disconnect".to_string(),
    ];
    assert_eq!(calls.paths(), [once.clone(), once].concat());
    Ok(())
}

#[tokio::test]
async fn a_server_address_that_is_not_http_is_refused_at_start() -> TestResult {
    for url in [
        "ftp://oneuptime.example.com",
        "mailto:ops@example.com",
        "not a url",
    ] {
        let err = RunnerIngestClient::new(url, Uuid::new_v4(), "key")
            .err()
            .ok_or_else(|| format!("{url} was accepted"))?;
        assert!(err.to_string().contains("ONEUPTIME_URL"), "{err}");
    }
    assert!(RunnerIngestClient::new("HTTPS://oneuptime.example.com", Uuid::new_v4(), "k").is_ok());
    Ok(())
}

#[tokio::test]
async fn the_heartbeat_names_the_runner_version_as_node_does() -> TestResult {
    let (base, calls) = serve(ok_everything()).await?;
    let runner_id = Uuid::new_v4();
    let client = RunnerIngestClient::new(&base, runner_id, "the-key")?;
    client
        .heartbeat("18.8.0", json!({"hostname": "web-1"}), true)
        .await?;
    let body = calls
        .body_of("/runner-ingest/heartbeat")
        .ok_or("no heartbeat")?;
    assert_eq!(
        body,
        json!({
            "agentId": runner_id.to_string(),
            "agentKey": "the-key",
            "agentVersion": "18.8.0",
            "hostInfo": {"hostname": "web-1"},
            "takesCodeFixes": true,
        })
    );
    Ok(())
}

#[test]
fn the_runner_version_is_app_version_as_in_node() -> TestResult {
    let mut env = EnvSource::new();
    assert_eq!(RunnerConfig::from_env(&env)?.runner_version, "1.0.0");
    env.set("APP_VERSION", "18.8.0");
    assert_eq!(RunnerConfig::from_env(&env)?.runner_version, "18.8.0");
    Ok(())
}

#[tokio::test]
async fn a_job_heartbeat_the_server_refuses_means_the_job_is_gone() -> TestResult {
    for (status, lost) in [
        (StatusCode::BAD_REQUEST, true),
        (StatusCode::FORBIDDEN, true),
        (StatusCode::NOT_FOUND, true),
        (StatusCode::CONFLICT, true),
        (StatusCode::GONE, true),
        (StatusCode::REQUEST_TIMEOUT, false),
        (StatusCode::TOO_MANY_REQUESTS, false),
        (StatusCode::BAD_GATEWAY, false),
    ] {
        let (base, _calls) = serve(Arc::new(move |_: &str, _: &Value| {
            (status, json!({"message": "no"}))
        }))
        .await?;
        let client = RunnerIngestClient::new(&base, Uuid::new_v4(), "key")?;
        let outcome = client
            .heartbeat_job(Uuid::new_v4(), Duration::from_secs(5))
            .await;
        if lost {
            assert_eq!(outcome?, JobHeartbeatOutcome::LeaseLost, "{status}");
        } else {
            // Retryable: the lease may still be the Runner's.
            let err = outcome
                .err()
                .ok_or_else(|| format!("{status} was not an error"))?;
            assert!(
                err.to_string().contains(&status.as_u16().to_string()),
                "{err}"
            );
        }
    }
    Ok(())
}
