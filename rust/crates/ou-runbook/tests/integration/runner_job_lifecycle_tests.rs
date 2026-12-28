//! A claimed job's life on the Runner against Node's executor
//! (`packages/Runner/Services/RunbookExecutor.ts`): the heartbeat before the
//! step starts, lease renewal while it runs, and delivering its result.

use axum::{
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json, Router,
};
use chrono::Utc;
use ou_config::EnvSource;
use ou_runbook::{
    run_claimed_job_lifecycle, ClaimedRunnerJob, RunbookStepType, RunnerCapabilitySet,
    RunnerConfig, RunnerHeartbeatReply, RunnerIngestClient, RunnerJobOrigin, RunnerJobResult,
    RunnerStepExecutor,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// One answer: status, extra headers, JSON body.
type Answer = (StatusCode, Vec<(&'static str, &'static str)>, Value);
type Responder = Arc<dyn Fn(&str, usize) -> Answer + Send + Sync>;

/// A request the server saw: when, its path, its body.
#[derive(Debug, Clone)]
struct Call {
    at: Instant,
    path: String,
    body: Value,
}

#[derive(Clone, Default)]
struct Calls(Arc<Mutex<Vec<Call>>>);

impl Calls {
    fn to(&self, suffix: &str) -> Vec<Call> {
        self.0
            .lock()
            .iter()
            .filter(|call| call.path.ends_with(suffix))
            .cloned()
            .collect()
    }
}

#[derive(Clone)]
struct ServerState {
    calls: Calls,
    responder: Responder,
}

async fn record(State(state): State<ServerState>, request: Request) -> Response {
    let path = request.uri().path().to_string();
    let bytes = axum::body::to_bytes(request.into_body(), usize::MAX)
        .await
        .unwrap_or_default();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let seen = state
        .calls
        .0
        .lock()
        .iter()
        .filter(|call| call.path == path)
        .count();
    let (status, headers, answer) = (state.responder)(&path, seen);
    state.calls.0.lock().push(Call {
        at: Instant::now(),
        path,
        body,
    });
    let mut header_map = HeaderMap::new();
    for (name, value) in headers {
        header_map.insert(name, HeaderValue::from_static(value));
    }
    (status, header_map, Json(answer)).into_response()
}

/// Starts a server whose answer to the `n`th request on a path is `responder(path, n)`.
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

fn ok(body: Value) -> Answer {
    (StatusCode::OK, Vec::new(), body)
}

fn unavailable() -> Answer {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Vec::new(),
        json!({"error": "busy"}),
    )
}

fn result() -> RunnerJobResult {
    RunnerJobResult {
        success: true,
        output: "done".to_string(),
        structured_output: None,
        exit_code: Some(0),
        error_message: None,
    }
}

fn executor() -> Result<RunnerStepExecutor, Box<dyn std::error::Error>> {
    let mut executor = RunnerStepExecutor::new(RunnerConfig::from_env(&EnvSource::new())?, "rk");
    let mut env = BTreeMap::new();
    env.insert("PATH".to_string(), "/usr/bin:/bin".to_string());
    executor.base_env_override = Some(env);
    Ok(executor)
}

fn bash_job(script: &str) -> ClaimedRunnerJob {
    ClaimedRunnerJob {
        job_id: Uuid::new_v4(),
        runbook_execution_id: None,
        origin: RunnerJobOrigin::Runbook,
        step_id: "s1".to_string(),
        step_type: RunbookStepType::Bash,
        script: script.to_string(),
        payload: json!({}),
        credential: None,
        inputs: json!({}),
        trigger: None,
        timeout_in_ms: 10_000,
        lease_expires_at: None,
        secret_values: Vec::new(),
    }
}

#[tokio::test]
async fn a_result_waits_as_long_as_the_server_asks_before_it_is_sent_again() -> TestResult {
    let (base, calls) = serve(Arc::new(|_: &str, seen: usize| match seen {
        0 => (
            StatusCode::SERVICE_UNAVAILABLE,
            vec![("retry-after", "1")],
            json!({}),
        ),
        1 => (
            StatusCode::TOO_MANY_REQUESTS,
            Vec::new(),
            json!({"retryAfterSeconds": 1}),
        ),
        _ => ok(json!({"accepted": true})),
    }))
    .await?;
    let client =
        RunnerIngestClient::new(&base, Uuid::new_v4(), "key")?.with_result_backoff_ms(5, 20);
    assert!(
        client
            .submit_job_result(Uuid::new_v4(), &result(), None)
            .await?
    );
    let attempts = calls.to("/result");
    assert_eq!(attempts.len(), 3);
    for pair in attempts.windows(2) {
        let waited = pair[1].at.duration_since(pair[0].at);
        assert!(waited >= Duration::from_millis(1_000), "waited {waited:?}");
        // Node adds at most half a second so Runners do not all come back at once.
        assert!(waited < Duration::from_millis(1_900), "waited {waited:?}");
    }
    Ok(())
}

#[tokio::test]
async fn a_result_is_not_sent_again_once_the_wait_outlasts_the_lease() -> TestResult {
    let (base, calls) = serve(Arc::new(|_: &str, _: usize| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            vec![("retry-after", "5")],
            json!({}),
        )
    }))
    .await?;
    let client =
        RunnerIngestClient::new(&base, Uuid::new_v4(), "key")?.with_result_backoff_ms(5, 20);
    let lease_end = Utc::now() + chrono::Duration::seconds(2);
    let err = client
        .submit_job_result(Uuid::new_v4(), &result(), Some(lease_end))
        .await
        .err()
        .ok_or("delivery said it succeeded")?;
    assert!(err.to_string().contains("503"), "{err}");
    assert_eq!(calls.to("/result").len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_result_the_server_refuses_counts_as_not_taken() -> TestResult {
    let (base, calls) = serve(Arc::new(|_: &str, _: usize| {
        (
            StatusCode::BAD_REQUEST,
            Vec::new(),
            json!({"message": "no"}),
        )
    }))
    .await?;
    let client =
        RunnerIngestClient::new(&base, Uuid::new_v4(), "key")?.with_result_backoff_ms(5, 20);
    assert!(
        !client
            .submit_job_result(Uuid::new_v4(), &result(), None)
            .await?
    );
    assert_eq!(calls.to("/result").len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_result_is_sent_again_while_heartbeats_keep_the_job() -> TestResult {
    // The lease the claim named ends while the step still runs; the job
    // heartbeats renew it, so the result is still worth sending again.
    let (base, calls) = serve(Arc::new(|path: &str, seen: usize| {
        if path.ends_with("/result") && seen < 2 {
            unavailable()
        } else {
            ok(json!({"status": "ok", "accepted": true}))
        }
    }))
    .await?;
    let client =
        RunnerIngestClient::new(&base, Uuid::new_v4(), "key")?.with_result_backoff_ms(5, 20);
    let job = ClaimedRunnerJob {
        lease_expires_at: Some(Utc::now() + chrono::Duration::milliseconds(200)),
        ..bash_job("sleep 0.6; echo done")
    };
    let accepted =
        run_claimed_job_lifecycle(&client, &executor()?, job, Duration::from_millis(100)).await?;
    assert!(accepted);
    let results = calls.to("/result");
    assert_eq!(results.len(), 3);
    assert_eq!(results[2].body["success"], json!(true));
    Ok(())
}

#[tokio::test]
async fn a_step_runs_when_the_server_does_not_answer_before_it_starts() -> TestResult {
    let (base, calls) = serve(Arc::new(|path: &str, _: usize| {
        if path.ends_with("/heartbeat") {
            unavailable()
        } else {
            ok(json!({"accepted": true}))
        }
    }))
    .await?;
    let client = RunnerIngestClient::new(&base, Uuid::new_v4(), "key")?;
    let accepted = run_claimed_job_lifecycle(
        &client,
        &executor()?,
        bash_job("echo ran"),
        Duration::from_secs(10),
    )
    .await?;
    assert!(accepted);
    let results = calls.to("/result");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].body["success"], json!(true));
    assert!(results[0].body["output"]
        .as_str()
        .is_some_and(|output| output.contains("ran")));
    Ok(())
}

#[tokio::test]
async fn a_step_the_server_stops_before_it_starts_is_not_run() -> TestResult {
    let dir = tempfile::TempDir::new()?;
    let marker = dir.path().join("ran");
    let (base, calls) = serve(Arc::new(|path: &str, _: usize| {
        if path.ends_with("/heartbeat") {
            ok(json!({"status": "ok", "stop": true, "reason": "kill-switch"}))
        } else {
            ok(json!({"accepted": true}))
        }
    }))
    .await?;
    let client = RunnerIngestClient::new(&base, Uuid::new_v4(), "key")?;
    let job = bash_job(&format!("touch {}", marker.display()));
    assert!(run_claimed_job_lifecycle(&client, &executor()?, job, Duration::from_secs(10)).await?);
    assert!(!marker.exists());
    let results = calls.to("/result");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].body["success"], json!(false));
    assert_eq!(
        results[0].body["errorMessage"],
        json!("The Runner did not run this step: when it was about to start it, OneUptime said to stop: kill-switch")
    );
    Ok(())
}

#[tokio::test]
async fn a_step_whose_job_is_gone_is_not_run_and_says_so_once() -> TestResult {
    let dir = tempfile::TempDir::new()?;
    let marker = dir.path().join("ran");
    let (base, calls) = serve(Arc::new(|path: &str, _: usize| {
        if path.ends_with("/heartbeat") {
            (
                StatusCode::CONFLICT,
                Vec::new(),
                json!({"message": "not yours"}),
            )
        } else {
            unavailable()
        }
    }))
    .await?;
    let client =
        RunnerIngestClient::new(&base, Uuid::new_v4(), "key")?.with_result_backoff_ms(5, 20);
    let job = bash_job(&format!("touch {}", marker.display()));
    // The result is told once: with the job gone, it is not sent again.
    assert!(
        run_claimed_job_lifecycle(&client, &executor()?, job, Duration::from_secs(10))
            .await
            .is_err()
    );
    assert!(!marker.exists());
    let results = calls.to("/result");
    assert_eq!(results.len(), 1);
    assert_eq!(
        results[0].body["errorMessage"],
        json!("The Runner did not run this step: when it was about to start it, the server answered that the job is no longer this Runner's (its lease lapsed and it was timed out, or it already ended).")
    );
    Ok(())
}

#[tokio::test]
async fn a_step_the_runner_refuses_is_refused_in_nodes_words_before_the_server_is_asked(
) -> TestResult {
    let global = {
        let mut config = RunnerConfig::from_env(&EnvSource::new())?;
        config.is_global_runner = true;
        RunnerStepExecutor::new(config, "gk")
    };
    let cases = [
        (
            &global,
            bash_job("echo hi"),
            "This is a global Runner: it runs JavaScript steps for every project, in a sandbox, and never Bash steps. Pick one of your own Runners for this step (Runbooks > Runners).",
        ),
        (
            &global,
            ClaimedRunnerJob {
                step_type: RunbookStepType::Ssh,
                ..bash_job("uptime")
            },
            "This is a global Runner: it runs JavaScript steps for every project, in a sandbox, and never SSH steps. Pick one of your own Runners for this step (Runbooks > Runners).",
        ),
        (
            &global,
            ClaimedRunnerJob {
                step_type: RunbookStepType::JavaScript,
                origin: RunnerJobOrigin::AiRemediation,
                ..bash_job("return 1;")
            },
            "This is a global Runner: it runs a runbook's own steps only, never commands composed by OneUptime AI.",
        ),
        (
            &global,
            ClaimedRunnerJob {
                step_type: RunbookStepType::JavaScript,
                credential: Some(json!({"token": "t"})),
                ..bash_job("return 1;")
            },
            "This is a global Runner: it is never handed a credential. Pick one of your own Runners for a step that needs one (Runbooks > Runners).",
        ),
    ];
    let project = executor()?;
    let manual = ClaimedRunnerJob {
        step_type: RunbookStepType::Manual,
        ..bash_job("")
    };
    let all = cases
        .into_iter()
        .chain([(&project, manual, "Unsupported step type: Manual")]);
    for (runner, job, message) in all {
        let (base, calls) =
            serve(Arc::new(|_: &str, _: usize| ok(json!({"accepted": true})))).await?;
        let client = RunnerIngestClient::new(&base, Uuid::new_v4(), "key")?;
        assert!(
            run_claimed_job_lifecycle(&client, runner, job.clone(), Duration::from_secs(10))
                .await?
        );
        assert!(calls.to("/heartbeat").is_empty(), "{message}");
        let results = calls.to("/result");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].body["success"], json!(false));
        assert_eq!(results[0].body["errorMessage"], json!(message));
        // Run directly, the step is refused the same way.
        assert_eq!(
            runner.execute(&job).await.error_message.as_deref(),
            Some(message)
        );
    }
    Ok(())
}

/// A server's heartbeat answer granting `ai_commands`, and saying whether the
/// Runner is global.
fn told(ai_commands: bool, is_global: Option<bool>) -> RunnerHeartbeatReply {
    RunnerHeartbeatReply {
        capabilities: Some(RunnerCapabilitySet {
            can_run_runbooks: true,
            can_run_code_fix_tasks: false,
            can_run_ai_commands: ai_commands,
        }),
        is_global_runner: is_global,
        raised_log_level: None,
    }
}

#[tokio::test]
async fn what_node_refuses_before_a_step_runs_is_refused_whatever_the_server_sent() -> TestResult {
    let in_cluster = {
        let mut config = RunnerConfig::from_env(&EnvSource::new())?;
        config.is_kubernetes_agent_mode = true;
        RunnerStepExecutor::new(config, "agent-key")
    };
    // AI commands granted, as the dashboard grants them.
    let granted = executor()?;
    granted.standing.note_heartbeat(&told(true, None));
    // Not granted: the dashboard never turned AI commands on.
    let not_granted = executor()?;
    // A Runner whose own environment says nothing, told by OneUptime it is global.
    let told_global = executor()?;
    told_global.standing.note_heartbeat(&told(true, Some(true)));

    let ai = |origin, step_type, script: &str, payload| ClaimedRunnerJob {
        origin,
        step_type,
        payload,
        ..bash_job(script)
    };
    let cases = [
        (
            &in_cluster,
            bash_job("cat /var/run/secrets/kubernetes.io/serviceaccount/token"),
            "This Runner is the Kubernetes agent's in-cluster Runner: it only runs policy-tiered kubectl for OneUptime AI and never Bash steps. Bash and SSH commands need a Runner installed on a host (Runbooks > Runners).",
        ),
        (
            &in_cluster,
            ClaimedRunnerJob {
                step_type: RunbookStepType::Kubernetes,
                ..bash_job("")
            },
            "This Runner is the Kubernetes agent's in-cluster Runner: it only runs policy-tiered kubectl for OneUptime AI and never Kubernetes steps. Bash and SSH commands need a Runner installed on a host (Runbooks > Runners).",
        ),
        (
            &not_granted,
            ai(RunnerJobOrigin::AiRemediation, RunbookStepType::Bash, "systemctl restart nginx", Value::Null),
            "This Runner does not accept AI-composed commands (disabled locally or by the dashboard).",
        ),
        (
            &granted,
            ai(RunnerJobOrigin::AiInvestigation, RunbookStepType::Bash, "cat /etc/hosts", Value::Null),
            "AI investigation jobs may only run read-only kubectl, not Bash.",
        ),
        (
            &granted,
            ai(RunnerJobOrigin::AiRemediation, RunbookStepType::JavaScript, "return 1;", Value::Null),
            "AI-composed jobs may not use step type JavaScript.",
        ),
        (
            &granted,
            ai(
                RunnerJobOrigin::AiRemediation,
                RunbookStepType::Ssh,
                "",
                json!({"command": "uptime", "script": "rm -rf /srv"}),
            ),
            "AI-composed SSH jobs carry a command, never a script.",
        ),
        (
            &granted,
            ai(RunnerJobOrigin::AiRemediation, RunbookStepType::Bash, "rm -rf /var/lib/app", Value::Null),
            "Refused by the Runner's command policy: recursive or forced file deletion.",
        ),
        (
            &granted,
            ai(
                RunnerJobOrigin::AiRemediation,
                RunbookStepType::Ssh,
                "",
                json!({"command": "sudo shutdown -h now"}),
            ),
            "Refused by the Runner's command policy: host shutdown or reboot.",
        ),
        (
            &told_global,
            bash_job("echo hi"),
            "This is a global Runner: it runs JavaScript steps for every project, in a sandbox, and never Bash steps. Pick one of your own Runners for this step (Runbooks > Runners).",
        ),
    ];
    for (runner, job, message) in cases {
        let (base, calls) =
            serve(Arc::new(|_: &str, _: usize| ok(json!({"accepted": true})))).await?;
        let client = RunnerIngestClient::new(&base, Uuid::new_v4(), "key")?;
        assert!(
            run_claimed_job_lifecycle(&client, runner, job.clone(), Duration::from_secs(10))
                .await?
        );
        assert!(calls.to("/heartbeat").is_empty(), "{message}");
        let results = calls.to("/result");
        assert_eq!(results.len(), 1, "{message}");
        assert_eq!(results[0].body["errorMessage"], json!(message));
    }

    // The server's later word replaces what it said: no longer global, a
    // Runner runs Bash again; an answer that says nothing leaves it.
    told_global
        .standing
        .note_heartbeat(&told(true, Some(false)));
    told_global.standing.note_heartbeat(&RunnerHeartbeatReply {
        capabilities: None,
        is_global_runner: None,
        raised_log_level: None,
    });
    assert!(!told_global.standing.is_global_runner());
    assert!(told_global.standing.capabilities().can_run_ai_commands);
    let ran = told_global.execute(&bash_job("echo hi")).await;
    assert!(ran.success, "{ran:?}");
    // A command the denylist does not refuse runs when AI commands are granted.
    let allowed = granted
        .execute(&ai(
            RunnerJobOrigin::AiRemediation,
            RunbookStepType::Bash,
            "echo restarted",
            Value::Null,
        ))
        .await;
    assert!(allowed.success, "{allowed:?}");
    Ok(())
}

#[tokio::test]
async fn a_step_the_server_stops_mid_run_finishes_and_reports_its_result() -> TestResult {
    let (base, calls) = serve(Arc::new(|path: &str, seen: usize| {
        if path.ends_with("/heartbeat") && seen > 0 {
            ok(json!({"status": "ok", "stop": true, "reason": "cancelled mid-run"}))
        } else {
            ok(json!({"status": "ok", "accepted": true}))
        }
    }))
    .await?;
    let client = RunnerIngestClient::new(&base, Uuid::new_v4(), "key")?;
    let accepted = run_claimed_job_lifecycle(
        &client,
        &executor()?,
        bash_job("sleep 0.5; echo finished"),
        Duration::from_millis(50),
    )
    .await?;
    assert!(accepted);
    assert!(calls.to("/heartbeat").len() > 2);
    let results = calls.to("/result");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].body["success"], json!(true));
    assert!(results[0].body["output"]
        .as_str()
        .is_some_and(|output| output.contains("finished")));
    Ok(())
}

#[tokio::test]
async fn a_step_whose_job_is_lost_mid_run_finishes_and_is_reported_once() -> TestResult {
    let (base, calls) = serve(Arc::new(|path: &str, seen: usize| {
        if path.ends_with("/heartbeat") {
            if seen == 0 {
                ok(json!({"status": "ok"}))
            } else {
                (
                    StatusCode::NOT_FOUND,
                    Vec::new(),
                    json!({"message": "gone"}),
                )
            }
        } else {
            unavailable()
        }
    }))
    .await?;
    let client =
        RunnerIngestClient::new(&base, Uuid::new_v4(), "key")?.with_result_backoff_ms(5, 20);
    let started = Instant::now();
    let outcome = run_claimed_job_lifecycle(
        &client,
        &executor()?,
        bash_job("sleep 0.5; echo finished"),
        Duration::from_millis(50),
    )
    .await;
    assert!(outcome.is_err());
    assert!(started.elapsed() >= Duration::from_millis(500));
    // Once the job is lost, no more heartbeats are sent for it.
    assert_eq!(calls.to("/heartbeat").len(), 2);
    let results = calls.to("/result");
    assert_eq!(results.len(), 1);
    assert!(results[0].body["output"]
        .as_str()
        .is_some_and(|output| output.contains("finished")));
    Ok(())
}

#[tokio::test]
async fn a_renewal_the_server_does_not_answer_leaves_the_step_running() -> TestResult {
    let (base, calls) = serve(Arc::new(|path: &str, seen: usize| {
        if path.ends_with("/heartbeat") && seen > 0 {
            unavailable()
        } else {
            ok(json!({"status": "ok", "accepted": true}))
        }
    }))
    .await?;
    let client = RunnerIngestClient::new(&base, Uuid::new_v4(), "key")?;
    assert!(
        run_claimed_job_lifecycle(
            &client,
            &executor()?,
            bash_job("sleep 0.4; echo finished"),
            Duration::from_millis(50),
        )
        .await?
    );
    assert!(calls.to("/heartbeat").len() > 2);
    let results = calls.to("/result");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].body["success"], json!(true));
    Ok(())
}
