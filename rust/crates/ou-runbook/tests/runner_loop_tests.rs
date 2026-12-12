//! The Runner's loops (`RunnerRuntime::run_until`) against a recording
//! OneUptime stand-in: what it claims, runs and reports, and how it stops.

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::{Json, Router};
use ou_config::EnvSource;
use ou_runbook::{RunnerConfig, RunnerRuntime};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Responder = Arc<dyn Fn(&str, usize) -> (StatusCode, Value) + Send + Sync>;

/// Every request the stand-in saw: its path and JSON body.
#[derive(Clone, Default)]
struct Calls(Arc<Mutex<Vec<(String, Value)>>>);

impl Calls {
    fn to(&self, suffix: &str) -> Vec<Value> {
        self.0
            .lock()
            .iter()
            .filter(|(path, _)| path.ends_with(suffix))
            .map(|(_, body)| body.clone())
            .collect()
    }
}

#[derive(Clone)]
struct StandIn {
    calls: Calls,
    responder: Responder,
}

async fn record(State(stand_in): State<StandIn>, request: Request) -> (StatusCode, Json<Value>) {
    let path = request.uri().path().to_string();
    let bytes = axum::body::to_bytes(request.into_body(), usize::MAX)
        .await
        .unwrap_or_default();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let seen = stand_in
        .calls
        .0
        .lock()
        .iter()
        .filter(|(earlier, _)| *earlier == path)
        .count();
    let (status, answer) = (stand_in.responder)(&path, seen);
    stand_in.calls.0.lock().push((path, body));
    (status, Json(answer))
}

/// The settings a Runner in these tests starts with, talking to `base`.
fn runner_env(base: &str, vars: &[(&str, &str)]) -> EnvSource {
    let mut env = EnvSource::new();
    env.set("ONEUPTIME_URL", base);
    env.set("ONEUPTIME_RUNNER_ID", Uuid::new_v4().to_string());
    env.set("ONEUPTIME_RUNNER_KEY", "runner-key-for-loop-tests");
    env.set("PORT", "0");
    env.set("ONEUPTIME_RUNNER_POLL_INTERVAL_MS", "1000");
    env.set("ONEUPTIME_RUNNER_JOB_HEARTBEAT_INTERVAL_MS", "1000");
    for (name, value) in vars {
        env.set(*name, *value);
    }
    env
}

/// Runs a Runner with `vars` against a stand-in answering with `responder`
/// until `done` holds for what it was sent, or `within` has passed; then
/// stops it and returns what it was sent.
async fn run(
    vars: &[(&str, &str)],
    responder: Responder,
    done: impl Fn(&Calls) -> bool,
    within: Duration,
) -> Result<Calls, Box<dyn std::error::Error>> {
    let calls = Calls::default();
    let app = Router::new().fallback(record).with_state(StandIn {
        calls: calls.clone(),
        responder,
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move { axum::serve(listener, app).await });

    let runtime = RunnerRuntime::from_config(RunnerConfig::from_env(&runner_env(&base, vars))?)?;
    let (stop, stopped) = watch::channel(false);
    let running = tokio::spawn(runtime.run_until(stopped));
    let deadline = Instant::now() + within;
    while !done(&calls) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    stop.send(true)?;
    tokio::time::timeout(Duration::from_secs(20), running)
        .await
        .map_err(|_| "the Runner did not stop")???;
    Ok(calls)
}

fn granting(runbooks: bool, ai_commands: bool) -> Value {
    json!({"capabilities": {
        "canRunRunbooks": runbooks,
        "canRunCodeFixTasks": false,
        "canRunAiCommands": ai_commands,
    }})
}

fn bash_job(script: &str) -> Value {
    json!({"job": {
        "jobId": Uuid::new_v4(),
        "stepId": "s1",
        "stepType": "Bash",
        "script": script,
        "timeoutInMs": 30_000,
    }})
}

fn origins(claim: &Value) -> Value {
    claim["allowedOrigins"].clone()
}

#[tokio::test]
async fn the_runner_claims_what_it_may_run_runs_it_and_reports_it() -> TestResult {
    let calls = run(
        &[],
        Arc::new(|path: &str, seen: usize| {
            let answer = if path.ends_with("/runner-ingest/heartbeat") {
                granting(true, true)
            } else if path.ends_with("/claim-next-job") && seen == 0 {
                bash_job("echo ran-by-the-loop")
            } else if path.ends_with("/claim-next-job") {
                json!({"job": null})
            } else {
                json!({"status": "ok", "accepted": true})
            };
            (StatusCode::OK, answer)
        }),
        |calls| {
            !calls.to("/result").is_empty()
                && calls
                    .to("/claim-next-job")
                    .iter()
                    .any(|claim| origins(claim).as_array().is_some_and(|all| all.len() == 3))
        },
        Duration::from_secs(10),
    )
    .await?;
    let results = calls.to("/result");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["success"], json!(true));
    assert!(results[0]["output"]
        .as_str()
        .is_some_and(|output| output.contains("ran-by-the-loop")));
    assert!(calls
        .to("/claim-next-job")
        .iter()
        .any(|claim| origins(claim) == json!(["Runbook", "AiRemediation", "AiInvestigation"])));
    assert_eq!(calls.to("/disconnect").len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_runner_granted_only_ai_commands_claims_only_those() -> TestResult {
    let calls = run(
        &[],
        Arc::new(|path: &str, _: usize| {
            let answer = if path.ends_with("/runner-ingest/heartbeat") {
                granting(false, true)
            } else {
                json!({"job": null})
            };
            (StatusCode::OK, answer)
        }),
        |calls| {
            calls
                .to("/claim-next-job")
                .iter()
                .any(|claim| origins(claim) == json!(["AiRemediation", "AiInvestigation"]))
        },
        Duration::from_secs(10),
    )
    .await?;
    assert!(calls
        .to("/claim-next-job")
        .iter()
        .any(|claim| origins(claim) == json!(["AiRemediation", "AiInvestigation"])));
    Ok(())
}

#[tokio::test]
async fn a_runner_that_may_run_nothing_claims_nothing() -> TestResult {
    let calls = run(
        &[("ONEUPTIME_RUNNER_ENABLE_RUNBOOKS", "false")],
        Arc::new(|_: &str, _: usize| (StatusCode::INTERNAL_SERVER_ERROR, json!({}))),
        |_| false,
        Duration::from_millis(1_300),
    )
    .await?;
    assert!(!calls.to("/runner-ingest/heartbeat").is_empty());
    assert!(calls.to("/claim-next-job").is_empty());
    Ok(())
}

#[tokio::test]
async fn global_and_agent_runners_ask_only_for_their_step_types() -> TestResult {
    for (switch, step_types) in [
        ("ONEUPTIME_RUNNER_IS_GLOBAL", json!(["JavaScript"])),
        (
            "ONEUPTIME_KUBERNETES_AGENT_MODE",
            json!(["Kubectl", "Kubernetes"]),
        ),
    ] {
        let calls = run(
            &[(switch, "true")],
            Arc::new(|path: &str, _: usize| {
                if path.ends_with("/claim-next-job") {
                    (StatusCode::OK, json!({"job": null}))
                } else {
                    (StatusCode::INTERNAL_SERVER_ERROR, json!({}))
                }
            }),
            |calls| !calls.to("/claim-next-job").is_empty(),
            Duration::from_secs(10),
        )
        .await?;
        let claims = calls.to("/claim-next-job");
        assert_eq!(claims[0]["stepTypes"], step_types, "{switch}");
    }
    Ok(())
}

#[tokio::test]
async fn a_runner_running_as_many_jobs_as_it_may_claims_no_more() -> TestResult {
    let calls = run(
        &[("ONEUPTIME_RUNNER_CONCURRENCY", "1")],
        Arc::new(|path: &str, _: usize| {
            let answer = if path.ends_with("/claim-next-job") {
                bash_job("sleep 4")
            } else {
                json!({"status": "ok"})
            };
            (StatusCode::OK, answer)
        }),
        |_| false,
        Duration::from_millis(2_500),
    )
    .await?;
    assert_eq!(calls.to("/claim-next-job").len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_runner_whose_port_is_taken_does_not_start() -> TestResult {
    let taken = TcpListener::bind("0.0.0.0:0").await?;
    let port = taken.local_addr()?.port().to_string();
    let env = runner_env("http://127.0.0.1:9", &[("PORT", &port)]);
    let runtime = RunnerRuntime::from_config(RunnerConfig::from_env(&env)?)?;
    let (_stop, stopped) = watch::channel(false);
    let refused = runtime.run_until(stopped).await;
    assert!(refused.is_err_and(|err| err.to_string().contains(&port)));
    Ok(())
}

#[tokio::test]
async fn a_runner_stops_when_nothing_can_tell_it_to_any_more() -> TestResult {
    let env = runner_env(
        "http://127.0.0.1:9",
        &[("ONEUPTIME_RUNNER_ENABLE_RUNBOOKS", "false")],
    );
    let runtime = RunnerRuntime::from_config(RunnerConfig::from_env(&env)?)?;
    let (stop, stopped) = watch::channel(false);
    let running = tokio::spawn(runtime.run_until(stopped));
    drop(stop);
    tokio::time::timeout(Duration::from_secs(10), running).await???;
    Ok(())
}

/// Connects to the Runner's `/metrics` server on `port` once it listens.
async fn connect_to_metrics(port: u16) -> Result<TcpStream, Box<dyn std::error::Error>> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match TcpStream::connect(("127.0.0.1", port)).await {
            Ok(stream) => return Ok(stream),
            Err(err) if Instant::now() >= deadline => return Err(err.into()),
            Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
        }
    }
}

#[tokio::test]
async fn a_connection_left_open_on_the_metrics_port_does_not_hold_the_runner_stop() -> TestResult {
    // The metrics server listens on every address, so anyone who reaches the
    // port can open a connection and send half a request.
    let port = TcpListener::bind("0.0.0.0:0").await?.local_addr()?.port();
    let env = runner_env(
        "http://127.0.0.1:9",
        &[
            ("ONEUPTIME_RUNNER_ENABLE_RUNBOOKS", "false"),
            ("PORT", &port.to_string()),
        ],
    );
    let runtime = RunnerRuntime::from_config(RunnerConfig::from_env(&env)?)?;
    let (stop, stopped) = watch::channel(false);
    let running = tokio::spawn(runtime.run_until(stopped));

    let mut held = connect_to_metrics(port).await?;
    held.write_all(b"GET /metrics HTTP/1.1\r\nHost: runner\r\n")
        .await?;
    // A whole request on a second connection, answered: the server accepts in
    // turn, so the half-sent one is in its hands before the stop.
    let mut scrape = connect_to_metrics(port).await?;
    scrape
        .write_all(b"GET /metrics HTTP/1.1\r\nHost: runner\r\nConnection: close\r\n\r\n")
        .await?;
    let mut answer = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), scrape.read_to_end(&mut answer))
        .await
        .map_err(|_| "the metrics server did not answer")??;
    assert!(String::from_utf8_lossy(&answer).starts_with("HTTP/1.1 200"));

    stop.send(true)?;
    tokio::time::timeout(Duration::from_secs(20), running)
        .await
        .map_err(|_| "the Runner did not stop: an open metrics connection held it")???;
    drop(held);
    Ok(())
}
