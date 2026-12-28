//! The Runner's ingest client against Node's `AgentClient`
//! (`packages/Runner/Services/RunnerClient.ts`), talking to a recording server.

use axum::{
    extract::{Request, State},
    http::StatusCode,
    Json, Router,
};
use ou_config::{EnvSource, BUILD_VERSION};
use ou_runbook::{
    JobHeartbeatOutcome, RunbookStepType, RunnerConfig, RunnerIngestClient, RunnerJobOrigin,
    RunnerJobResult,
};
use ou_runtime::fleet_logs::{CheckInLines, FleetLogs, Line};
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
    tokio::spawn(async move { axum::serve(listener, app).await });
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
        structured_output: None,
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
        client.heartbeat("1.0.0", json!({}), false, None).await?;
        client
            .claim_next_job(&[RunnerJobOrigin::Runbook], &[RunbookStepType::Bash])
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
        let refused = RunnerIngestClient::new(url, Uuid::new_v4(), "key");
        assert!(
            refused.is_err_and(|err| err.to_string().contains("ONEUPTIME_URL")),
            "{url}"
        );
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
        .heartbeat("18.8.0", json!({"hostname": "web-1"}), true, None)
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

/// A OneUptime of any release reads them: those before this one were sent them by Node's Runner.
#[tokio::test]
async fn the_heartbeat_has_what_a_global_runner_logged_as_node_sends_it() -> TestResult {
    let logs: &'static FleetLogs = Box::leak(Box::default());
    for (level, text, reference) in [
        ("WARN", "The disk is 91% full", None),
        ("INFO", "nobody asked", None),
        ("ERROR", "A step failed", Some("1a2b3c4d".to_string())),
    ] {
        logs.hold(Line {
            at: "2026-12-25T03:12:09.120Z".parse()?,
            level,
            text: text.to_string(),
            reference,
            sent_by: None,
        });
    }
    let (base, calls) = serve(ok_everything()).await?;
    let client = RunnerIngestClient::new(&base, Uuid::new_v4(), "key")?;
    let logged = CheckInLines::of(logs).read("runner-1");
    client.heartbeat("18.8.0", json!({}), false, logged).await?;
    let body = calls.body_of("/heartbeat").ok_or("no heartbeat")?;
    let line = |level: &str, message: &str, reference: Option<&str>| {
        json!({
            "time": "2026-12-25T03:12:09.120Z",
            "level": level,
            "reference": reference,
            "message": message,
            "stack": null,
        })
    };
    assert_eq!(
        body["recentLogLines"],
        json!({ "hostname": "runner-1", "lines": [
            line("WARN", "The disk is 91% full", None),
            line("ERROR", "A step failed", Some("1a2b3c4d")),
        ] })
    );
    Ok(())
}

/// A Runner started without its image has no `APP_VERSION`: it reports the release it was built
/// from, not one that never was.
#[test]
fn the_runner_version_is_app_version_else_the_release_it_was_built_from() -> TestResult {
    let mut env = EnvSource::new();
    assert_eq!(RunnerConfig::from_env(&env)?.runner_version, BUILD_VERSION);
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
            assert!(
                outcome.is_err_and(|err| err.to_string().contains(&status.as_u16().to_string())),
                "{status}"
            );
        }
    }
    Ok(())
}

/// An address nothing listens on.
async fn unreachable() -> Result<String, Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    drop(listener);
    Ok(format!("http://{address}"))
}

#[tokio::test]
async fn a_heartbeat_without_a_version_leaves_agent_version_out() -> TestResult {
    let (base, calls) = serve(ok_everything()).await?;
    let client = RunnerIngestClient::new(&base, Uuid::new_v4(), "key")?;
    client.heartbeat("", json!({}), false, None).await?;
    let body = calls.body_of("/heartbeat").ok_or("no heartbeat")?;
    assert!(body.get("agentVersion").is_none(), "{body}");
    Ok(())
}

#[tokio::test]
async fn every_call_to_a_server_that_does_not_answer_fails() -> TestResult {
    let client = RunnerIngestClient::new(&unreachable().await?, Uuid::new_v4(), "key")?
        .with_result_backoff_ms(1, 2);
    assert!(client
        .heartbeat("1.0.0", json!({}), false, None)
        .await
        .is_err());
    assert!(client
        .claim_next_job(&[RunnerJobOrigin::Runbook], &[RunbookStepType::Bash])
        .await
        .is_err());
    assert!(client
        .heartbeat_job(Uuid::new_v4(), Duration::from_secs(5))
        .await
        .is_err());
    assert!(client.disconnect().await.is_err());
    // A result is tried RESULT_SUBMIT_MAX_ATTEMPTS times, then given up.
    let given_up = client
        .submit_job_result(Uuid::new_v4(), &result(true), None)
        .await;
    assert!(
        given_up.is_err_and(|err| err.to_string().contains("exhausted 6 attempts")),
        "result"
    );
    Ok(())
}

/// Whoever reads the Runner's log learns what OneUptime said of a heartbeat, and of one that
/// never reached it where to look.
#[tokio::test]
async fn a_refused_heartbeat_says_why() -> TestResult {
    let key = "the-runners-own-key";
    for (status, answer, says) in [
        (
            StatusCode::BAD_REQUEST,
            json!({"message": "Invalid agentId or agentKey"}),
            "HTTP 400: Invalid agentId or agentKey",
        ),
        (
            StatusCode::TOO_MANY_REQUESTS,
            json!({"message": format!("{key} is one of too many wrong keys.")}),
            "is one of too many wrong keys.",
        ),
        (StatusCode::BAD_GATEWAY, json!("a proxy's page"), "HTTP 502"),
        (StatusCode::NOT_FOUND, json!({}), "HTTP 404. This request"),
        (
            StatusCode::NOT_FOUND,
            json!({"message": "Not Found."}),
            "HTTP 404: Not Found. This request",
        ),
    ] {
        let answered = answer.clone();
        let (base, _) = serve(Arc::new(move |_: &str, _: &Value| {
            (status, answered.clone())
        }))
        .await?;
        let client = RunnerIngestClient::new(&base, Uuid::new_v4(), key)?;
        let heartbeat = client.heartbeat("1.0.0", json!({}), false, None).await;
        let error = heartbeat.err().ok_or("a refused heartbeat was taken")?;
        let explanation = error.explanation();
        assert!(explanation.contains(says), "{explanation}");
        assert!(!explanation.contains(key), "{explanation}");
        let names_the_address = explanation.contains("Check that ONEUPTIME_URL is the address")
            && explanation.contains("the proxy in front of it");
        assert_eq!(names_the_address, status == StatusCode::NOT_FOUND);
        assert_eq!(error.reason(), format!("HTTP {}", status.as_u16()));
    }
    Ok(())
}

/// Whoever reads the Runner's log learns why OneUptime cannot be reached, whatever was asked.
#[tokio::test]
async fn a_oneuptime_that_does_not_answer_is_told_of_with_the_reason() -> TestResult {
    let gone = TcpListener::bind("127.0.0.1:0").await?.local_addr()?;
    let client = RunnerIngestClient::new(&format!("http://{gone}"), Uuid::new_v4(), "key")?;
    let heartbeat = client.heartbeat("1.0.0", json!({}), false, None).await;
    let heartbeat = heartbeat.err().ok_or("nothing listens there")?;
    let claim = client.claim_next_job(&[], &[]).await;
    let claim = claim.err().ok_or("nothing listens there")?;
    for said in [heartbeat.explanation(), claim.explanation()] {
        assert!(said.contains(&gone.to_string()), "{said}");
        assert!(said.contains("Connection refused"), "{said}");
    }
    Ok(())
}

#[tokio::test]
async fn answers_the_runner_cannot_use_are_errors() -> TestResult {
    let (base, _) = serve(Arc::new(|path: &str, _body: &Value| {
        if path.ends_with("/claim-next-job") {
            (StatusCode::OK, json!({"job": {"jobId": "not-a-uuid"}}))
        } else {
            (StatusCode::INTERNAL_SERVER_ERROR, json!({}))
        }
    }))
    .await?;
    let client = RunnerIngestClient::new(&base, Uuid::new_v4(), "key")?;
    assert!(client
        .heartbeat("1.0.0", json!({}), false, None)
        .await
        .is_err());
    assert!(client.disconnect().await.is_err());
    let claimed = client
        .claim_next_job(&[RunnerJobOrigin::Runbook], &[RunbookStepType::Bash])
        .await;
    assert!(claimed.is_err_and(|err| err.to_string().contains("invalid claimed job JSON")));
    Ok(())
}

#[tokio::test]
async fn a_claimed_job_without_origin_or_timeout_gets_the_defaults() -> TestResult {
    let job_id = Uuid::new_v4();
    let (base, _) = serve(Arc::new(move |_: &str, _body: &Value| {
        (
            StatusCode::OK,
            json!({"job": {"jobId": job_id, "stepId": "s1", "stepType": "Bash"}}),
        )
    }))
    .await?;
    let client = RunnerIngestClient::new(&base, Uuid::new_v4(), "key")?;
    let job = client
        .claim_next_job(&[RunnerJobOrigin::Runbook], &[RunbookStepType::Bash])
        .await?
        .ok_or("no job")?;
    assert_eq!(job.job_id, job_id);
    assert_eq!(job.origin, RunnerJobOrigin::Runbook);
    assert_eq!(job.timeout_in_ms, 300_000);
    Ok(())
}

#[tokio::test]
async fn a_stop_the_server_gives_no_reason_for_is_explained() -> TestResult {
    // Answered last first.
    let answers = Arc::new(Mutex::new(vec![
        json!({"stop": false}),
        json!({"stop": true, "reason": "x".repeat(600)}),
        json!({"stop": true, "reason": "  "}),
        json!({"stop": true}),
    ]));
    let (base, _) = serve(Arc::new(move |_: &str, _body: &Value| {
        (StatusCode::OK, answers.lock().pop().unwrap_or_default())
    }))
    .await?;
    let client = RunnerIngestClient::new(&base, Uuid::new_v4(), "key")?;
    let mut outcomes = Vec::new();
    for _ in 0..4 {
        outcomes.push(
            client
                .heartbeat_job(Uuid::new_v4(), Duration::from_secs(5))
                .await?,
        );
    }
    let unexplained = JobHeartbeatOutcome::Stop("OneUptime said to stop this step.".to_string());
    assert_eq!(
        outcomes,
        vec![
            unexplained.clone(),
            unexplained,
            JobHeartbeatOutcome::Stop("x".repeat(500)),
            JobHeartbeatOutcome::Renewed,
        ]
    );
    Ok(())
}

#[tokio::test]
async fn the_runner_follows_a_redirect_only_on_its_own_server() -> TestResult {
    use axum::http::header::LOCATION;
    use axum::routing::post;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let elsewhere = format!("http://localhost:{port}/runner-ingest/disconnect");
    let app = Router::new()
        .route(
            "/same/runner-ingest/disconnect",
            post(|| async { (StatusCode::TEMPORARY_REDIRECT, [(LOCATION, "/moved")]) }),
        )
        .route("/moved", post(|| async { StatusCode::OK }))
        .route(
            "/other/runner-ingest/disconnect",
            post(move || {
                let elsewhere = elsewhere.clone();
                async move { (StatusCode::TEMPORARY_REDIRECT, [(LOCATION, elsewhere)]) }
            }),
        )
        .route(
            "/loop/runner-ingest/disconnect",
            post(|| async {
                (
                    StatusCode::TEMPORARY_REDIRECT,
                    [(LOCATION, "/loop/runner-ingest/disconnect")],
                )
            }),
        );
    tokio::spawn(async move { axum::serve(listener, app).await });
    let client = |prefix: &str| {
        RunnerIngestClient::new(
            &format!("http://127.0.0.1:{port}/{prefix}"),
            Uuid::new_v4(),
            "key",
        )
    };
    client("same")?.disconnect().await?;
    // Another host name is another server, even on the same machine.
    assert!(client("other")?.disconnect().await.is_err());
    assert!(client("loop")?.disconnect().await.is_err());
    Ok(())
}

#[tokio::test]
async fn the_sign_off_waits_for_its_answer_as_nodes_does() -> TestResult {
    // Node's sign-off waits as long as its every request does (30 s): an
    // answer 6 s late is still taken.
    let app = Router::new().fallback(|| async {
        tokio::time::sleep(Duration::from_secs(6)).await;
        Json(json!({"status": "ok"}))
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move { axum::serve(listener, app).await });
    let client = RunnerIngestClient::new(&base, Uuid::new_v4(), "key")?;
    tokio::time::timeout(Duration::from_secs(20), client.disconnect()).await??;
    Ok(())
}
