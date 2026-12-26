//! The Runner's loops (`RunnerRuntime::run_until`) against a recording
//! OneUptime stand-in: what it claims, runs and reports, how it stops, and
//! what it removes of its steps' secrets when it starts and stops, and of the
//! workspaces that code fixes left.

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use chrono::{TimeDelta, Utc};
use ou_config::EnvSource;
use ou_http_kit::testing::CalledServer;
use ou_runbook::{
    RunnerCapabilitySet, RunnerConfig, RunnerIngestClient, RunnerMetricsState, RunnerOtlpExporter,
    RunnerRuntime,
};
use ou_runtime::own_telemetry::OwnTelemetryCollector;
use ou_runtime::{init_tracing_with_collector, LogOutput, LogStream};
use ou_security::GLOBAL_AI_AGENT_GONE_MESSAGE;
use ou_testkit::CapturedLog;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{watch, Notify};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Responder = Arc<dyn Fn(&str, usize) -> (StatusCode, Value) + Send + Sync>;

/// A port nothing listens on now, for a Runner's own server (`PORT`): Node's
/// Runner reads `PORT=0` as no port and keeps its default, 3875.
fn free_port() -> Result<String, Box<dyn std::error::Error>> {
    Ok(std::net::TcpListener::bind("0.0.0.0:0")?
        .local_addr()?
        .port()
        .to_string())
}

/// Every request the stand-in saw: its path and JSON body.
#[derive(Clone, Debug, Default)]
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

/// The settings a Runner in these tests starts with, talking to `base`, and
/// the temporary directory it is given (`TMPDIR`), its own: a Runner
/// empties its steps' directories there when it starts and stops.
fn runner_env(
    base: &str,
    vars: &[(&str, &str)],
) -> Result<(EnvSource, TempDir), Box<dyn std::error::Error>> {
    let temp = TempDir::new()?;
    let mut env = EnvSource::new();
    env.set("ONEUPTIME_URL", base);
    env.set("ONEUPTIME_RUNNER_ID", Uuid::new_v4().to_string());
    env.set("ONEUPTIME_RUNNER_KEY", "runner-key-for-loop-tests");
    env.set("PORT", free_port()?);
    env.set("ONEUPTIME_RUNNER_POLL_INTERVAL_MS", "1000");
    env.set("ONEUPTIME_RUNNER_JOB_HEARTBEAT_INTERVAL_MS", "1000");
    env.set("TMPDIR", temp.path().display().to_string());
    for (name, value) in vars {
        env.set(*name, *value);
    }
    Ok((env, temp))
}

/// A stand-in answering with `responder`, what it was sent, and where it is.
async fn stand_in(responder: Responder) -> Result<(Calls, String), Box<dyn std::error::Error>> {
    let calls = Calls::default();
    let app = Router::new().fallback(record).with_state(StandIn {
        calls: calls.clone(),
        responder,
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move { axum::serve(listener, app).await });
    Ok((calls, base))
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
    run_with(vars, |_| {}, responder, done, within).await
}

/// [`run`], for a Runner that `hurry` makes quicker than its settings can.
async fn run_with(
    vars: &[(&str, &str)],
    hurry: impl FnOnce(&mut RunnerConfig),
    responder: Responder,
    done: impl Fn(&Calls) -> bool,
    within: Duration,
) -> Result<Calls, Box<dyn std::error::Error>> {
    let (calls, base) = stand_in(responder).await?;
    let (env, _temp) = runner_env(&base, vars)?;
    let mut config = RunnerConfig::from_env(&env)?;
    hurry(&mut config);
    let runtime = RunnerRuntime::from_config(config)?;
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

/// A firewall in front of OneUptime, and its access log, know the Runner by this name.
#[tokio::test]
async fn every_request_to_oneuptime_names_the_runner_and_its_version() -> TestResult {
    let answer = json!({"job": null, "capabilities": {"canRunCodeFixTasks": true}});
    let oneuptime = CalledServer::answering(&answer.to_string()).await?;
    let url = oneuptime.url();
    let vars = [
        ("APP_VERSION", "19.0.0"),
        ("OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT", url.as_str()),
        ("OPENTELEMETRY_EXPORTER_OTLP_HEADERS", "x-oneuptime-token=t"),
    ];
    let (env, _temp) = runner_env(&url, &vars)?;
    let config = RunnerConfig::from_env(&env)?;
    let (roots, _) = config.trust_roots();
    // The answer holds no Runner for the cluster: the request is what counts here.
    let version = config.runner_version.as_str();
    let posture = serde_json::Map::new();
    let registered = RunnerIngestClient::register_kubernetes_agent(
        &url, "cluster", "key", version, &posture, None, None,
    );
    assert!(registered.await.is_err());
    let telemetry = RunnerOtlpExporter::from_config(&config, &roots).ok_or("no telemetry")?;
    let metrics = RunnerMetricsState::new(RunnerCapabilitySet::default(), None);
    telemetry.export_metrics_once(&metrics, 1.0).await?;

    let runner =
        RunnerRuntime::from_config(config)?.with_code_fix_poll_interval(Duration::from_millis(25));
    let (stop, stopped) = watch::channel(false);
    let running = tokio::spawn(runner.run_until(stopped));
    let asked_for = [
        "POST /runner-ingest/register-kubernetes-agent ",
        "POST /v1/metrics ",
        "POST /runner-ingest/heartbeat ",
        "POST /runner-ingest/claim-next-job ",
        "POST /api/ai-agent",
    ];
    let missing = |callers: &[String]| {
        let is_missing = |asked: &&str| !callers.iter().any(|call| call.starts_with(*asked));
        asked_for.into_iter().filter(is_missing).collect::<Vec<_>>()
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    while !missing(&oneuptime.callers()).is_empty() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    stop.send(true)?;
    tokio::time::timeout(Duration::from_secs(20), running).await???;
    let callers = oneuptime.callers();
    assert_eq!(missing(&callers), [""; 0], "{callers:?}");
    let unnamed = |call: &&String| !call.ends_with(" OneUptime-Runner/19.0.0");
    assert_eq!(callers.iter().find(unnamed), None);
    Ok(())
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

const HEARTBEAT: &str = "/runner-ingest/heartbeat";
const REGISTER: &str = "/runner-ingest/register-kubernetes-agent";
const CLAIM: &str = "/runner-ingest/claim-next-job";
const AI_AGENT: &str = "/api/ai-agent/alive";
const CODE_FIX: &str = "/api/ai-agent-task/get-pending-task";

/// The settings of the Runner that older Kubernetes agent charts install in a cluster.
const IN_CLUSTER: &[(&str, &str)] = &[
    ("ONEUPTIME_RUNNER_ID", ""),
    ("ONEUPTIME_KUBERNETES_CLUSTER_NAME", "prod-eu"),
    ("ONEUPTIME_INGESTION_KEY", "ingestion-key"),
    ("ONEUPTIME_KUBERNETES_AGENT_CHART_VERSION", "14.0.8"),
    ("ONEUPTIME_KUBECTL_WRITE_NAMESPACES", "web"),
];

/// What a registration is answered that makes the cluster's Runner one with `key`.
fn registered(key: &str) -> (StatusCode, Value) {
    let mut answer = granting(false, true);
    answer["runnerId"] = json!(Uuid::new_v4());
    answer["runnerKey"] = json!(key);
    answer["bindingState"] = json!("already_bound");
    (StatusCode::OK, answer)
}

fn in_a_hurry(config: &mut RunnerConfig) {
    config.heartbeat_interval_ms = 50;
    config.poll_interval_ms = 20;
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
                    (StatusCode::OK, json!({"status": "ok"}))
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

/// A server that is still starting refuses the first heartbeats and already
/// answers claims. A global Runner that took a job then would run it as a
/// project's own Runner does, without what keeps projects apart.
#[tokio::test]
async fn a_runner_takes_nothing_before_oneuptime_has_said_what_it_is() -> TestResult {
    let answered_before_the_claims = Arc::new(Mutex::new(Vec::new()));
    let answered = Arc::new(Mutex::new(false));
    let (seen, has_answered) = (
        Arc::clone(&answered_before_the_claims),
        Arc::clone(&answered),
    );
    let calls = run(
        &[],
        Arc::new(move |path: &str, times: usize| {
            if path.ends_with("/runner-ingest/heartbeat") {
                if times < 2 {
                    return (StatusCode::SERVICE_UNAVAILABLE, json!({}));
                }
                *has_answered.lock() = true;
                let mut said = granting(true, false);
                said["isGlobalRunner"] = json!(true);
                return (StatusCode::OK, said);
            }
            if path.ends_with("/claim-next-job") {
                seen.lock().push(*has_answered.lock());
            }
            (StatusCode::OK, json!({"job": null}))
        }),
        |calls| !calls.to("/claim-next-job").is_empty(),
        // The heartbeats' interval is a minute: the two that failed are sent again sooner.
        Duration::from_secs(20),
    )
    .await?;
    let claims = calls.to("/claim-next-job");
    assert_eq!(claims[0]["stepTypes"], json!(["JavaScript"]), "{claims:?}");
    assert!(
        answered_before_the_claims.lock().iter().all(|told| *told),
        "a job was asked for before a heartbeat was answered"
    );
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
    let (env, _temp) = runner_env("http://127.0.0.1:9", &[("PORT", &port)])?;
    let runtime = RunnerRuntime::from_config(RunnerConfig::from_env(&env)?)?;
    let (_stop, stopped) = watch::channel(false);
    let refused = runtime.run_until(stopped).await;
    assert!(refused.is_err_and(|err| err.to_string().contains(&port)));
    Ok(())
}

#[tokio::test]
async fn a_runner_stops_when_nothing_can_tell_it_to_any_more() -> TestResult {
    let (env, _temp) = runner_env(
        "http://127.0.0.1:9",
        &[("ONEUPTIME_RUNNER_ENABLE_RUNBOOKS", "false")],
    )?;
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
    let (env, _temp) = runner_env(
        "http://127.0.0.1:9",
        &[
            ("ONEUPTIME_RUNNER_ENABLE_RUNBOOKS", "false"),
            ("PORT", &port.to_string()),
        ],
    )?;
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

/// What the Runner's port answers on `path`, once it listens: its status
/// and its body.
async fn probe(port: u16, path: &str) -> Result<(u16, Value), Box<dyn std::error::Error>> {
    connect_to_metrics(port).await?;
    let answer = reqwest::get(format!("http://127.0.0.1:{port}{path}")).await?;
    Ok((answer.status().as_u16(), answer.json().await?))
}

#[tokio::test]
async fn a_runner_is_ready_once_oneuptime_answers_its_heartbeat() -> TestResult {
    for (answers, ready) in [
        (
            false,
            (
                500,
                json!({"message": "Runner is not registered with the OneUptime server yet."}),
            ),
        ),
        (true, (200, json!({"status": "ok"}))),
    ] {
        let port = TcpListener::bind("0.0.0.0:0").await?.local_addr()?.port();
        let (calls, base) = stand_in(Arc::new(move |_: &str, _: usize| {
            if answers {
                (StatusCode::OK, granting(false, false))
            } else {
                (StatusCode::SERVICE_UNAVAILABLE, json!({}))
            }
        }))
        .await?;
        let (env, _temp) = runner_env(&base, &[("PORT", &port.to_string())])?;
        let runtime = RunnerRuntime::from_config(RunnerConfig::from_env(&env)?)?;
        let (stop, stopped) = watch::channel(false);
        let running = tokio::spawn(runtime.run_until(stopped));
        let deadline = Instant::now() + Duration::from_secs(10);
        while calls.to("/runner-ingest/heartbeat").is_empty() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // The answer is taken in once the heartbeat's request has returned.
        let mut seen = probe(port, "/status/ready").await?;
        while seen != ready && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
            seen = probe(port, "/status/ready").await?;
        }
        assert_eq!(seen, ready, "OneUptime answers: {answers}");
        assert_eq!(
            probe(port, "/status/live").await?,
            (200, json!({"status": "ok"}))
        );
        stop.send(true)?;
        tokio::time::timeout(Duration::from_secs(20), running)
            .await
            .map_err(|_| "the Runner did not stop")???;
    }
    Ok(())
}

/// Leaves in `temp` what a step of a Runner killed mid-step leaves: its
/// directory in the Runner's kubeconfig or SSH directory (`parent`), with
/// its secret and its HOME.
fn plant(temp: &Path, parent: &str, step: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let dir = temp.join(parent).join(step);
    std::fs::create_dir_all(dir.join("home"))?;
    std::fs::write(dir.join("config"), "left by a step")?;
    Ok(dir)
}

/// What is in `dir`, by name.
fn names_in(dir: &Path) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        names.push(entry?.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    Ok(names)
}

/// Starts a Runner with `env` against a stand-in that grants it nothing,
/// and returns once it has told OneUptime it is there: what it does before
/// anything else is done. Then `meanwhile` runs, and the Runner is stopped.
async fn start_then_stop(
    calls: &Calls,
    env: &EnvSource,
    meanwhile: impl FnOnce() -> TestResult,
) -> TestResult {
    let runtime = RunnerRuntime::from_config(RunnerConfig::from_env(env)?)?;
    let (stop, stopped) = watch::channel(false);
    let running = tokio::spawn(runtime.run_until(stopped));
    let deadline = Instant::now() + Duration::from_secs(10);
    while calls.to("/runner-ingest/heartbeat").is_empty() {
        if Instant::now() >= deadline {
            return Err("the Runner never told OneUptime it was there".into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    meanwhile()?;
    stop.send(true)?;
    tokio::time::timeout(Duration::from_secs(20), running)
        .await
        .map_err(|_| "the Runner did not stop")???;
    Ok(())
}

fn granting_nothing() -> Responder {
    Arc::new(|_: &str, _: usize| (StatusCode::OK, granting(false, false)))
}

#[tokio::test]
async fn what_a_killed_step_left_is_gone_once_the_runner_starts_and_once_it_stops() -> TestResult {
    let (calls, base) = stand_in(granting_nothing()).await?;
    let (env, temp) = runner_env(&base, &[])?;
    let kubeconfigs = temp.path().join("oneuptime-kubectl");
    let ssh = temp.path().join("oneuptime-ssh");
    plant(temp.path(), "oneuptime-kubectl", "job-abc123")?;
    plant(temp.path(), "oneuptime-kubectl", "job-def456")?;
    plant(temp.path(), "oneuptime-ssh", "job-0a1b2c")?;
    // A stray file goes too: nothing else belongs there.
    std::fs::write(kubeconfigs.join("stray"), "x")?;
    // What is not in the Runner's step directories stays.
    std::fs::write(temp.path().join("not-the-runners"), "x")?;

    let mut left_at_start = Vec::new();
    let mut late = Vec::new();
    start_then_stop(&calls, &env, || {
        left_at_start = [names_in(&kubeconfigs)?, names_in(&ssh)?].concat();
        // What a step leaves while the Runner runs goes when it stops.
        late = vec![
            plant(temp.path(), "oneuptime-kubectl", "job-late")?,
            plant(temp.path(), "oneuptime-ssh", "job-late")?,
        ];
        Ok(())
    })
    .await?;

    assert_eq!(left_at_start, Vec::<String>::new());
    assert!(late.iter().all(|dir| !dir.exists()), "{late:?}");
    assert_eq!(names_in(&kubeconfigs)?, Vec::<String>::new());
    assert_eq!(names_in(&ssh)?, Vec::<String>::new());
    assert_eq!(
        names_in(temp.path())?,
        ["not-the-runners", "oneuptime-kubectl", "oneuptime-ssh"]
    );
    Ok(())
}

#[tokio::test]
async fn a_runner_removes_nothing_but_what_is_in_its_own_step_directories() -> TestResult {
    let (calls, base) = stand_in(granting_nothing()).await?;
    let (env, temp) = runner_env(&base, &[])?;
    // A link in place of the kubeconfig directory is not followed: what it
    // leads to is not the Runner's (Node's sweep empties it).
    let elsewhere = temp.path().join("elsewhere");
    std::fs::create_dir(&elsewhere)?;
    std::fs::write(elsewhere.join("keep"), "x")?;
    std::os::unix::fs::symlink(&elsewhere, temp.path().join("oneuptime-kubectl"))?;
    // A step directory that cannot be removed is left; the rest go.
    let stuck = plant(temp.path(), "oneuptime-ssh", "job-stuck")?;
    std::fs::write(stuck.join("home").join("held"), "x")?;
    std::fs::set_permissions(stuck.join("home"), std::fs::Permissions::from_mode(0o500))?;
    let other = plant(temp.path(), "oneuptime-ssh", "job-other")?;

    let mut left_at_start = Vec::new();
    let started = start_then_stop(&calls, &env, || {
        left_at_start = names_in(&temp.path().join("oneuptime-ssh"))?;
        Ok(())
    })
    .await;
    let held = stuck.join("home").join("held").exists();
    std::fs::set_permissions(stuck.join("home"), std::fs::Permissions::from_mode(0o700))?;
    started?;

    assert_eq!(left_at_start, ["job-stuck"]);
    assert!(held);
    assert!(!other.exists());
    assert_eq!(names_in(&elsewhere)?, ["keep"]);
    Ok(())
}

/// Leaves in `temp` the workspace of a code fix that began `hours` ago, with its clone.
fn plant_workspace(temp: &Path, hours: i64) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let made = (Utc::now() - TimeDelta::hours(hours)).timestamp_millis();
    let id = Uuid::new_v4().simple();
    let workspaces = temp.join("oneuptime-ai-agent");
    std::fs::create_dir_all(&workspaces)?;
    // Put there whole: a Runner may be looking.
    let whole = temp.join(format!("whole-{id}"));
    std::fs::create_dir_all(whole.join("acme__app").join(".git"))?;
    let workspace = workspaces.join(format!("task-{made}-{id}"));
    std::fs::rename(whole, &workspace)?;
    Ok(workspace)
}

/// A Runner that is killed in the middle of a code fix leaves the clone of the repository. It goes
/// when a Runner starts, or while one runs, and a fix that is at work keeps its own.
#[tokio::test]
async fn the_workspace_a_killed_code_fix_left_goes_at_the_start_and_while_the_runner_runs(
) -> TestResult {
    let log = CapturedLog::default();
    let _listening = log.listen();
    let (_calls, base) = stand_in(granting_nothing()).await?;
    let (env, temp) = runner_env(&base, &[])?;
    let at_work = plant_workspace(temp.path(), 23)?;
    let no_workspace = temp.path().join("oneuptime-ai-agent").join("notes");
    std::fs::create_dir(&no_workspace)?;
    let taken_back = |times: usize| {
        let says = "Reclaimed 1 abandoned code-fix workspace from a previous run.";
        let lines = log.lines();
        lines.iter().filter(|line| line.contains(says)).count() == times
    };
    let runtime = RunnerRuntime::from_config(RunnerConfig::from_env(&env)?)?
        .with_workspace_sweep_interval(Duration::from_millis(50));
    let (stop, stopped) = watch::channel(false);

    let left_before = plant_workspace(temp.path(), 25)?;
    let running = tokio::spawn(runtime.run_until(stopped));
    let deadline = Instant::now() + Duration::from_secs(20);
    while !taken_back(1) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let left_meanwhile = plant_workspace(temp.path(), 25)?;
    while !taken_back(2) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    stop.send(true)?;
    tokio::time::timeout(Duration::from_secs(20), running)
        .await
        .map_err(|_| "the Runner did not stop")???;

    assert!(taken_back(2), "{:?}", log.lines());
    assert!(!left_before.exists() && !left_meanwhile.exists());
    assert!(at_work.exists() && no_workspace.exists());
    Ok(())
}

/// OneUptime keeps what a heartbeat says of the Runner in place of what it said before, so
/// every one says all of it: without its cluster no Runner is used for one.
#[tokio::test]
async fn every_heartbeat_says_where_a_runner_runs_and_what_its_host_allows() -> TestResult {
    let machine = ["arch", "hostname", "kubernetes", "platform", "release"];
    for (vars, cluster, fields) in [
        (IN_CLUSTER, json!("prod-eu"), machine.to_vec()),
        (
            &IN_CLUSTER[1..],
            Value::Null,
            [&["arch", "codeAgentSandbox"][..], &machine[1..]].concat(),
        ),
    ] {
        let calls = run_with(
            vars,
            in_a_hurry,
            Arc::new(|path: &str, _: usize| match path {
                REGISTER => registered("key-1"),
                _ => (StatusCode::OK, json!({"status": "ok"})),
            }),
            |calls| calls.to(HEARTBEAT).len() >= 2,
            Duration::from_secs(20),
        )
        .await?;
        let heartbeats = calls.to(HEARTBEAT);
        assert!(heartbeats.len() >= 2);
        for heartbeat in heartbeats {
            let host = heartbeat["hostInfo"].as_object().ok_or("no hostInfo")?;
            assert_eq!(host.keys().collect::<Vec<_>>(), fields);
            assert_eq!(host["kubernetes"]["writeNamespaces"], json!(["web"]));
            assert_eq!(
                host["kubernetes"].get("clusterIdentifier").cloned(),
                Some(cluster.clone()).filter(|cluster| !cluster.is_null())
            );
        }
    }
    Ok(())
}

/// Somebody reset the key of the in-cluster Runner in the dashboard, or deleted the Runner.
#[tokio::test]
async fn an_in_cluster_runner_whose_key_is_refused_registers_again_and_goes_on() -> TestResult {
    let is_refused = Arc::new(AtomicBool::new(true));
    let refused = Arc::clone(&is_refused);
    let calls = run_with(
        IN_CLUSTER,
        in_a_hurry,
        Arc::new(move |path: &str, seen: usize| match path {
            REGISTER if seen == 0 => registered("key-1"),
            REGISTER => {
                refused.store(false, Ordering::SeqCst);
                registered("key-2")
            }
            HEARTBEAT if refused.load(Ordering::SeqCst) => (
                StatusCode::BAD_REQUEST,
                json!({"message": "Invalid agentId or agentKey"}),
            ),
            // A command it was handed before, whose result goes out with the new key.
            path if path.ends_with("/result") && refused.load(Ordering::SeqCst) => {
                (StatusCode::SERVICE_UNAVAILABLE, json!({}))
            }
            path if path.ends_with("/claim-next-job") && seen == 0 => {
                (StatusCode::OK, bash_job("echo never run here"))
            }
            _ => (StatusCode::OK, json!({"status": "ok", "accepted": true})),
        }),
        |calls| {
            calls
                .to("/result")
                .iter()
                .any(|result| result["agentKey"] == "key-2")
                && calls
                    .to(HEARTBEAT)
                    .iter()
                    .any(|heartbeat| heartbeat["agentKey"] == "key-2")
        },
        Duration::from_secs(20),
    )
    .await?;

    let registrations = calls.to(REGISTER);
    assert_eq!(registrations.len(), 2);
    assert_eq!(registrations[0].get("previousRunnerKey"), None);
    assert_eq!(registrations[1]["previousRunnerKey"], "key-1");
    for registration in &registrations {
        assert_eq!(registration["clusterName"], "prod-eu");
        assert_eq!(registration["agentChartVersion"], "14.0.8");
        assert_eq!(registration["writeNamespaces"], json!(["web"]));
    }
    let with_the_old_key = |calls: Vec<Value>| {
        calls
            .iter()
            .filter(|call| call["agentKey"] == "key-1")
            .count()
    };
    assert_eq!(with_the_old_key(calls.to(HEARTBEAT)), 3);
    assert_eq!(calls.to("/disconnect")[0]["agentKey"], "key-2");
    Ok(())
}

/// Sets up this process's log as that of a Runner that exports its own logs too.
fn log_as_a_runner() {
    let output = LogOutput {
        service: "runner",
        json: true,
        stream: LogStream::Stderr,
    };
    init_tracing_with_collector(output, "info", Some(&OwnTelemetryCollector::new()));
}

/// What a heartbeat has of this process's log: every message, and those with `marker`.
fn logged<'a>(heartbeat: &'a Value, marker: &str) -> (usize, Vec<&'a str>) {
    let lines = heartbeat["recentLogLines"]["lines"].as_array();
    let messages: Vec<&str> = lines
        .into_iter()
        .flatten()
        .filter_map(|line| line["message"].as_str())
        .collect();
    let all = messages.len();
    let marked = messages
        .into_iter()
        .filter_map(|message| message.strip_prefix(marker));
    (all, marked.collect())
}

/// OneUptime Health lists them (#17503): each once, however often a heartbeat fails.
#[tokio::test]
async fn a_global_runners_heartbeat_has_what_it_warned_of_since_the_last_answered_one() -> TestResult
{
    log_as_a_runner();
    let marker = format!("{}: ", Uuid::new_v4().simple());
    tracing::warn!("{marker}as it started, token=for-nobody");
    let of_the_server = marker.clone();
    let calls = run_with(
        &[],
        in_a_hurry,
        Arc::new(move |path: &str, seen: usize| {
            if path != HEARTBEAT {
                return (StatusCode::OK, json!({"job": null}));
            }
            let marker = &of_the_server;
            // What the Runner logs while its heartbeat waits for the answer.
            match seen {
                1 => tracing::error!("{marker}then this"),
                2 => (0..60).for_each(|number| tracing::warn!("{marker}{number}")),
                _ => tracing::info!("{marker}nobody asked"),
            }
            if seen == 1 {
                return (StatusCode::BAD_GATEWAY, json!({}));
            }
            let mut said = granting(false, false);
            said["isGlobalRunner"] = json!(true);
            (StatusCode::OK, said)
        }),
        |calls| calls.to(HEARTBEAT).len() >= 5,
        Duration::from_secs(20),
    )
    .await?;
    let heartbeats = calls.to(HEARTBEAT);
    // It does not know yet that it is a global Runner.
    assert_eq!(heartbeats[0].get("recentLogLines"), None);
    let first = "as it started, token=[REDACTED]";
    assert_eq!(logged(&heartbeats[1], &marker).1, [first]);
    let (host, sent_from) = (
        &heartbeats[1]["hostInfo"]["hostname"],
        &heartbeats[1]["recentLogLines"]["hostname"],
    );
    assert!(host.is_string(), "{host}");
    assert_eq!(sent_from, host);
    // That one was not answered.
    assert_eq!(logged(&heartbeats[2], &marker).1, [first, "then this"]);
    // Of more than fifty, the last.
    let (all, marked) = logged(&heartbeats[3], &marker);
    assert_eq!(all, 50);
    assert_eq!(marked.last(), Some(&"59"));
    assert!(!marked.contains(&"0"), "{marked:?}");
    assert_eq!(logged(&heartbeats[4], &marker).1, Vec::<&str>::new());
    Ok(())
}

/// It runs on its project's machines, and its log stays there: OneUptime says which Runner is a
/// global one, and not the Runner's host.
#[tokio::test]
async fn a_projects_own_runner_sends_nothing_of_its_log() -> TestResult {
    log_as_a_runner();
    for is_global in ["false", "true"] {
        tracing::warn!("for its project alone");
        let calls = run_with(
            &[("ONEUPTIME_RUNNER_IS_GLOBAL", is_global)],
            in_a_hurry,
            Arc::new(|path: &str, _: usize| match path {
                HEARTBEAT => (StatusCode::OK, granting(false, false)),
                _ => (StatusCode::OK, json!({"job": null})),
            }),
            |calls| calls.to(HEARTBEAT).len() >= 3,
            Duration::from_secs(20),
        )
        .await?;
        let heartbeats = calls.to(HEARTBEAT);
        assert!(heartbeats.len() >= 3);
        for heartbeat in &heartbeats {
            assert_eq!(heartbeat.get("recentLogLines"), None, "{is_global}");
        }
    }
    Ok(())
}

/// A server that is away, or restarting, says nothing about the key: giving the Runner another
/// one then would only add to the outage.
#[tokio::test]
async fn a_runner_whose_server_is_away_keeps_its_key() -> TestResult {
    let calls = run_with(
        IN_CLUSTER,
        in_a_hurry,
        Arc::new(|path: &str, _: usize| match path {
            REGISTER => registered("key-1"),
            HEARTBEAT => (StatusCode::BAD_GATEWAY, json!({})),
            _ => (StatusCode::OK, json!({"job": null})),
        }),
        |calls| calls.to(HEARTBEAT).len() >= 8,
        Duration::from_secs(20),
    )
    .await?;
    assert!(calls.to(HEARTBEAT).len() >= 8);
    assert_eq!(calls.to(REGISTER).len(), 1);
    Ok(())
}

/// A project's own Runner has the key an operator gave it, and nothing to register with.
#[tokio::test]
async fn a_projects_own_runner_whose_key_is_refused_does_not_register() -> TestResult {
    let calls = run_with(
        &IN_CLUSTER[1..],
        in_a_hurry,
        Arc::new(|path: &str, seen: usize| match path {
            HEARTBEAT if seen > 0 => (StatusCode::BAD_REQUEST, json!({})),
            _ => (StatusCode::OK, json!({"job": null})),
        }),
        |calls| calls.to(HEARTBEAT).len() >= 8,
        Duration::from_secs(20),
    )
    .await?;
    assert!(calls.to(HEARTBEAT).len() >= 8);
    assert!(calls.to(REGISTER).is_empty());
    Ok(())
}

/// A registration that keeps being refused, by an ingestion key that was revoked for example,
/// is not tried without an end: five times, then after three refused heartbeats again.
#[tokio::test]
async fn a_runner_that_cannot_register_again_goes_on_with_its_key_for_a_while() -> TestResult {
    let calls = run_with(
        IN_CLUSTER,
        in_a_hurry,
        Arc::new(|path: &str, seen: usize| match path {
            REGISTER if seen == 0 => registered("key-1"),
            REGISTER => (
                StatusCode::UNAUTHORIZED,
                json!({"message": "Invalid ingestion token."}),
            ),
            HEARTBEAT => (StatusCode::BAD_REQUEST, json!({})),
            _ => (StatusCode::OK, json!({"job": null})),
        }),
        |calls| calls.to(REGISTER).len() >= 8,
        Duration::from_secs(20),
    )
    .await?;
    let order: Vec<bool> = calls
        .0
        .lock()
        .iter()
        .filter(|(path, _)| [REGISTER, HEARTBEAT].contains(&path.as_str()))
        .map(|(path, _)| path == REGISTER)
        .collect();
    let rounds: Vec<usize> = order.chunk_by(|a, b| a == b).map(<[bool]>::len).collect();
    assert_eq!(rounds[..5], [1, 3, 5, 3, rounds[4]], "{order:?}");
    assert!((1..=5).contains(&rounds[4]));
    Ok(())
}

/// OneUptime has made it the cluster's Runner by the time it answers. Without its sign-off the
/// pod that follows would be refused until this one counts as offline.
#[tokio::test]
async fn a_runner_stopped_while_it_registers_signs_off_with_the_key_it_is_given() -> TestResult {
    let calls = Calls::default();
    let is_asked = Arc::new(Notify::new());
    let asked = Arc::clone(&is_asked);
    let app = Router::new()
        .route(
            REGISTER,
            post(move || {
                asked.notify_one();
                async {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    let (status, answer) = registered("key-1");
                    (status, Json(answer))
                }
            }),
        )
        .fallback(record)
        .with_state(StandIn {
            calls: calls.clone(),
            responder: Arc::new(|_: &str, _: usize| (StatusCode::OK, json!({"status": "ok"}))),
        });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move { axum::serve(listener, app).await });
    let (env, _temp) = runner_env(&base, IN_CLUSTER)?;
    let runtime = RunnerRuntime::from_config(RunnerConfig::from_env(&env)?)?;
    let (stop, stopped) = watch::channel(false);
    let running = tokio::spawn(runtime.run_until(stopped));
    tokio::time::timeout(Duration::from_secs(15), is_asked.notified()).await?;

    stop.send(true)?;
    tokio::time::timeout(Duration::from_secs(20), running).await???;

    let left = calls.to("/disconnect");
    assert_eq!(left.len(), 1);
    assert_eq!(left[0]["agentKey"], "key-1");
    assert!(calls.to(HEARTBEAT).is_empty());
    Ok(())
}

fn no_runners_key() -> (StatusCode, Value) {
    (
        StatusCode::BAD_REQUEST,
        json!({"message": "Invalid agentId or agentKey"}),
    )
}

fn nothing_to_do() -> (StatusCode, Value) {
    (StatusCode::OK, json!({"job": null, "task": null}))
}

/// Before Runners a container of its own did a project's code fixes. The upgrade guide promises
/// that the Runner's image goes on doing them with that container's ID and key.
#[tokio::test]
async fn a_runner_with_an_old_ai_agents_id_and_key_does_its_code_fixes_and_nothing_else(
) -> TestResult {
    let log = CapturedLog::default();
    let _listening = log.listen();
    let calls = run_with(
        &[],
        in_a_hurry,
        Arc::new(|path: &str, _: usize| match path {
            HEARTBEAT => no_runners_key(),
            AI_AGENT => (
                StatusCode::OK,
                json!({"status": "ok", "agentKind": "AIAgent"}),
            ),
            _ => nothing_to_do(),
        }),
        |calls| !calls.to(CODE_FIX).is_empty() && calls.to(HEARTBEAT).len() >= 4,
        Duration::from_secs(20),
    )
    .await?;
    let heartbeats = calls.to(HEARTBEAT);
    let check_ins = calls.to(AI_AGENT);
    assert_eq!(check_ins[0]["aiAgentId"], heartbeats[0]["agentId"]);
    assert_eq!(check_ins[0]["aiAgentKey"], heartbeats[0]["agentKey"]);
    assert_eq!(calls.to(CODE_FIX)[0]["aiAgentId"], heartbeats[0]["agentId"]);
    // The agent is there as long as it says so.
    assert!(check_ins.len() + 1 >= heartbeats.len(), "{check_ins:?}");
    assert!(calls.to(CLAIM).is_empty(), "{calls:?}");
    let said: Vec<String> = log
        .lines()
        .into_iter()
        .filter(|line| line.contains("Registered with legacy AI Agent credentials."))
        .collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].contains("Create a Runner under Runbooks > Runners and switch to its id and key"),
        "{said:?}"
    );
    Ok(())
}

/// An ID and key that are no AI agent's either change nothing: the Runner asks for no work and
/// sends its heartbeat again. A global AI agent's are told what to start instead, and so is
/// whoever reads the Runner's log.
#[tokio::test]
async fn a_runner_whose_id_and_key_are_no_ai_agents_goes_on_as_a_runner() -> TestResult {
    let refused = |said: &str| (StatusCode::BAD_REQUEST, json!({ "message": said }));
    let a_runners_own = (
        StatusCode::OK,
        json!({"status": "ok", "agentKind": "Runner"}),
    );
    for (answer, says_what_to_start) in [
        (refused("Invalid AI Agent ID or AI Agent Key"), 0),
        (refused(GLOBAL_AI_AGENT_GONE_MESSAGE), 1),
        (a_runners_own, 0),
    ] {
        let log = CapturedLog::default();
        let _listening = log.listen();
        let to_an_agent = answer.clone();
        let calls = run_with(
            &[],
            in_a_hurry,
            Arc::new(move |path: &str, seen: usize| match path {
                HEARTBEAT if seen < 4 => no_runners_key(),
                HEARTBEAT => (StatusCode::OK, granting(true, false)),
                AI_AGENT => to_an_agent.clone(),
                _ => nothing_to_do(),
            }),
            |calls| !calls.to(CLAIM).is_empty(),
            Duration::from_secs(20),
        )
        .await?;
        assert_eq!(calls.to(AI_AGENT).len(), 1, "{answer:?}");
        assert!(calls.to(CODE_FIX).is_empty(), "{answer:?}");
        let order = calls
            .0
            .lock()
            .iter()
            .map(|(path, _)| path.clone())
            .collect::<Vec<_>>();
        let claimed_after = order.iter().take_while(|path| *path != CLAIM);
        let heartbeats = claimed_after.filter(|path| *path == HEARTBEAT).count();
        assert!(heartbeats >= 5, "{answer:?}: {order:?}");
        let lines = log.lines();
        let with = |text: &str| lines.iter().filter(|line| line.contains(text)).count();
        assert_eq!(
            with(GLOBAL_AI_AGENT_GONE_MESSAGE),
            says_what_to_start,
            "{answer:?}"
        );
        assert_eq!(with("legacy AI Agent credentials"), 0, "{answer:?}");
        assert_eq!(
            with("HTTP 400: Invalid agentId or agentKey"),
            1,
            "{answer:?}"
        );
    }
    Ok(())
}

/// Its heartbeat was refused for a while. Once one is accepted it is the Runner it is, whatever
/// the server said of its ID and key as an AI agent's.
#[tokio::test]
async fn an_accepted_heartbeat_makes_a_runner_of_an_ai_agent_again() -> TestResult {
    let calls = run_with(
        &[],
        in_a_hurry,
        Arc::new(|path: &str, seen: usize| match path {
            HEARTBEAT if seen < 3 => no_runners_key(),
            HEARTBEAT if seen == 3 => (StatusCode::OK, granting(true, false)),
            HEARTBEAT => no_runners_key(),
            AI_AGENT => (StatusCode::OK, json!({"status": "ok"})),
            _ => nothing_to_do(),
        }),
        |calls| !calls.to(CLAIM).is_empty() && calls.to(HEARTBEAT).len() >= 8,
        Duration::from_secs(20),
    )
    .await?;
    assert!(!calls.to(CLAIM).is_empty());
    assert!(calls.to(HEARTBEAT).len() >= 8);
    // Refused again later, it is not taken for an AI agent any more.
    assert_eq!(calls.to(AI_AGENT).len(), 3);
    Ok(())
}
