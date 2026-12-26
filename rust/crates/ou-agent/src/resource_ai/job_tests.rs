//! What OneUptime is told of the jobs it hands a resource AI agent.

use super::agent::ResourceAgent;
use super::*;
use crate::ai_agent::in_memory::{told_of, usual_pace};
use crate::ai_agent::jobs::JobReport;
use crate::ai_agent::{AiAgent, AiAgentKind};
use crate::health::HealthState;
use crate::test_support::write_script;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use flate2::read::GzDecoder;
use parking_lot::Mutex;
use std::error::Error;
use std::io::Read;

type TestResult = Result<(), Box<dyn Error>>;

/// What OneUptime is told of `job` by an agent of this configuration, which starts `program` for
/// its command when one is given.
pub(crate) async fn told_of_job(
    config: &ResourceAiConfig,
    env: &EnvSource,
    job: &ResourceCommandJob,
    program: Option<&str>,
) -> Result<JobReport, Box<dyn Error>> {
    let told = told_of_raw_job(
        config,
        env,
        json!({
            "jobId": job.job_id,
            "origin": job.origin,
            "stepId": "step-1",
            "stepType": "ResourceCommand",
            "timeoutInMs": job.timeout_in_ms,
            "leaseExpiresAt": "2026-12-25T10:00:30.000Z",
            "payload": job.payload,
        }),
        program,
    )
    .await?;
    let exit_code = told.get("exitCode").and_then(Value::as_i64);
    Ok(JobReport {
        success: told["success"] == json!(true),
        output: told["output"].as_str().ok_or("no output")?.to_string(),
        exit_code: exit_code.map(i32::try_from).transpose()?,
        error_message: told["errorMessage"].as_str().map(str::to_string),
    })
}

/// The body of the report of a job, as it comes.
async fn told_of_raw_job(
    config: &ResourceAiConfig,
    env: &EnvSource,
    job: Value,
    program: Option<&str>,
) -> Result<Value, Box<dyn Error>> {
    let nowhere = ResourceAiIngestClient::new("http://127.0.0.1:1", "key", Client::new());
    let env = Arc::new(env.clone());
    let agent = ResourceAgent::new(config.clone(), env, nowhere).starting(program);
    told_of(Arc::new(agent), job).await
}

/// A job of an investigation for the host `web-01`.
fn job(command: &[&str]) -> Value {
    json!({
        "jobId": "job-1",
        "origin": "AiInvestigation",
        "stepType": "ResourceCommand",
        "timeoutInMs": 5_000,
        "payload": {
            "resourceType": "Host",
            "resourceIdentifier": "web-01",
            "program": command.first(),
            "args": command.get(1..),
            "tier": "Read",
        },
    })
}

fn host_agent() -> ResourceAiConfig {
    let mut config = ResourceAiConfig::from_env(&EnvSource::new(), Some(AiResourceType::Host));
    config.resource_identifier = "web-01".to_string();
    config
}

/// A job that is none for a resource AI agent: refused before the agent looks at its command,
/// and told as one that never ran.
#[tokio::test]
async fn a_job_that_is_none_for_a_resource_agent_is_refused() -> TestResult {
    let credential = "the job carries a credential, but this agent only uses the credentials of its own environment.";
    let rows = [
        (
            "stepType",
            json!("Bash"),
            "it only runs resource commands, and this job is a \"Bash\" step.",
        ),
        (
            "stepType",
            Value::Null,
            "it only runs resource commands, and this job is a \"(unknown)\" step.",
        ),
        ("credentialId", json!("cred-1"), credential),
        ("kubernetesCredential", json!({}), credential),
        ("payload", Value::Null, "the job arrived without a command."),
        (
            "origin",
            json!("Runbook"),
            "it only runs commands for OneUptime AI investigations and fixes, and this job came from \"Runbook\".",
        ),
    ];
    for (field, value, reason) in rows {
        let mut job = job(&["uname", "-a"]);
        job[field] = value;
        let told = told_of_raw_job(&host_agent(), &EnvSource::new(), job, Some("echo")).await?;
        let expected = json!({
            "agentId": "agent-1",
            "agentKey": "key-1",
            "success": false,
            "output": "",
            "errorMessage": format!("Refused by the Host AI agent: {reason}"),
        });
        assert_eq!(told, expected, "{field}");
    }
    Ok(())
}

/// A field without a value is no credential: OneUptime names them all.
#[tokio::test]
async fn a_command_that_ran_is_reported_with_its_output_and_exit_code() -> TestResult {
    let mut job = job(&["uname", "-a"]);
    job["credentialId"] = Value::Null;
    let told = told_of_raw_job(&host_agent(), &EnvSource::new(), job, Some("echo")).await?;
    let expected = json!({
        "agentId": "agent-1",
        "agentKey": "key-1",
        "success": true,
        "output": "[stdout]\n-a\n",
        "exitCode": 0,
    });
    assert_eq!(told, expected);
    Ok(())
}

/// Whatever kind of resource the agent is of: what the executor could not even begin has no
/// exit code, and nothing that reads like the output of a command.
#[tokio::test]
async fn a_command_that_could_not_be_started_is_reported_as_one_that_never_ran() -> TestResult {
    let cases = [
        ("DatabaseServer", "db ping"),
        ("XcpNgPool", "xo-cli rest get vms"),
        ("OpenStackCloud", "openstack server list"),
        ("AwsAccount", "cloud describe-account"),
        ("ProxmoxCluster", "pvesh get /version"),
        ("VMwareVCenter", "govc about"),
    ];
    for (kind, command) in cases {
        let kind = AiResourceType::parse(kind).ok_or(kind)?;
        let mut config = ResourceAiConfig::from_env(&EnvSource::new(), Some(kind));
        config.resource_identifier = "one".to_string();
        let argv = ou_resource_policy::tokenize_resource_command(command)?;
        let job = ResourceCommandJob {
            job_id: "job-1".to_string(),
            origin: "AiInvestigation".to_string(),
            timeout_in_ms: Some(5_000),
            payload: json!({
                "resourceType": kind.info().wire_name,
                "resourceIdentifier": "one",
                "program": argv.first(),
                "args": argv.get(1..),
                "tier": "Read",
            }),
        };
        let told = told_of_job(&config, &EnvSource::new(), &job, None).await?;
        let reason = told.error_message.clone().unwrap_or_default();
        assert!(!reason.is_empty(), "{command}: {told:?}");
        assert_eq!(told, JobReport::never_started(reason), "{command}");
    }
    Ok(())
}

/// What a OneUptime over HTTP saw of a job: which call, whether it was compressed, and its body.
type Calls = Arc<Mutex<Vec<(String, bool, Value)>>>;

/// The whole way of a job over HTTP. OneUptime restarts as the command ends, so its report is
/// sent again.
#[tokio::test]
async fn a_job_goes_from_oneuptime_to_the_resource_and_back_over_http() -> TestResult {
    let calls = Calls::default();
    let handler = |State(calls): State<Calls>, uri: Uri, headers: HeaderMap, body: Bytes| async move {
        let path = uri.path().trim_start_matches("/resource-ai-agent-ingest");
        let is_compressed = headers.contains_key("content-encoding");
        let body = if is_compressed {
            let mut text = String::new();
            let read = GzDecoder::new(body.as_ref()).read_to_string(&mut text);
            read.map(|_| serde_json::from_str(&text).unwrap_or_default())
                .unwrap_or_default()
        } else {
            serde_json::from_slice(&body).unwrap_or_default()
        };
        let nth = {
            let mut calls = calls.lock();
            calls.push((path.to_string(), is_compressed, body));
            calls.iter().filter(|(seen, ..)| seen == path).count()
        };
        let (status, answer) = match path {
            "/register" => (200, json!({ "agentId": "agent-1", "agentKey": "key-1" })),
            "/claim-next-job" if nth == 1 => {
                let mut job = job(&["ps", "aux"]);
                job["jobId"] = json!("job/1");
                (200, json!({ "job": job }))
            }
            "/claim-next-job" => (200, json!({ "job": null })),
            "/job/job%2F1/result" if nth == 1 => (503, json!({})),
            _ => (200, json!({ "status": "ok", "accepted": true })),
        };
        let status = StatusCode::from_u16(status).unwrap_or_default();
        (status, axum::Json(answer))
    };
    let app = axum::Router::new()
        .fallback(handler)
        .with_state(Arc::clone(&calls));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, app).await });

    let dir = tempfile::tempdir()?;
    let program = dir.path().join("ps");
    write_script(&program, "#!/bin/sh\nyes 'root 1 init' | head -c 3000\n")?;
    let program = program.display().to_string();
    let client = ResourceAiIngestClient::new(&base, "key", Client::new());
    let ingest = client.ingest();
    let env = Arc::new(EnvSource::new());
    let agent = ResourceAgent::new(host_agent(), env, client).starting(Some(&program));
    let (words, pace) = (agent.words(), usual_pace());
    let health = Arc::new(HealthState::new("test"));
    let agent = AiAgent::new(Arc::new(agent), ingest, words, pace, health);
    let (stop, stopped) = watch::channel(false);
    let ends = tokio::spawn(agent.run(stopped));
    let reports = || {
        let calls = calls.lock();
        let reports = calls.iter().filter(|(path, ..)| path.ends_with("/result"));
        reports.cloned().collect::<Vec<_>>()
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while reports().len() < 2 && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    stop.send(true)?;
    ends.await??;
    server.abort();

    let reports = reports();
    assert_eq!(reports.len(), 2, "{reports:?}");
    for (path, is_compressed, body) in reports {
        assert_eq!(path, "/job/job%2F1/result");
        assert!(is_compressed);
        assert_eq!(body["agentKey"], "key-1");
        assert_eq!(
            (&body["success"], &body["exitCode"]),
            (&json!(true), &json!(0))
        );
        let output = body["output"].as_str().unwrap_or_default();
        assert!(output.starts_with("[stdout]\nroot 1 init\n"), "{output}");
        assert_eq!(output.len(), "[stdout]\n".len() + 3000);
    }
    Ok(())
}

/// OneUptime keeps the agent that registers for a swarm for as long as it is online, so the
/// agent of a worker leaves that place to a manager's.
#[tokio::test]
async fn a_swarm_agent_registers_on_a_manager_only() -> TestResult {
    let dir = tempfile::tempdir()?;
    let docker = dir.path().join("docker");
    let script = format!(
        r#"#!/bin/sh
case "$1" in
  version) echo '{{"Server":{{"Version":"29.4.3","ApiVersion":"1.52"}}}}' ;;
  info) cat '{}/info' ;;
  *) exit 1 ;;
esac
"#,
        dir.path().display()
    );
    write_script(&docker, &script)?;
    let is_in_control = |says: Value| {
        let swarm = json!({ "LocalNodeState": "active", "ControlAvailable": says });
        let info = json!({ "Swarm": swarm }).to_string();
        std::fs::write(dir.path().join("info"), info)
    };
    let agent_of = |kind| {
        let mut config = ResourceAiConfig::from_env(&EnvSource::new(), Some(kind));
        config.resource_identifier = "prod-swarm".to_string();
        let nowhere = ResourceAiIngestClient::new("http://127.0.0.1:1", "key", Client::new());
        let program = docker.display().to_string();
        ResourceAgent::new(config, Arc::new(EnvSource::new()), nowhere).starting(Some(&program))
    };
    let agent = agent_of(AiResourceType::DockerSwarmCluster);
    // Nothing is known of its node yet.
    assert_eq!(agent.held_back().await, None);

    is_in_control(json!(false))?;
    agent.look().await;
    let said = agent.held_back().await.unwrap_or_default();
    assert_eq!(said, "This node is a swarm worker, and the Docker Swarm AI agent only works on a manager, so it does not register for the cluster \"prod-swarm\" from here: a registered agent that cannot run anything would keep the manager's agent out. It checks again every 60s and registers once this node is a manager. Run the AI agent on one manager node (install.sh leaves it out on the others).");
    // Its engine restarts: the node is still the worker it was.
    std::fs::write(dir.path().join("info"), "")?;
    assert_eq!(agent.held_back().await.as_deref(), Some(said.as_str()));
    assert_eq!(agent.held_back().await.as_deref(), Some(said.as_str()));
    // It is a manager now, which the agent sees for itself.
    is_in_control(json!(true))?;
    assert_eq!(agent.held_back().await, None);
    let role = agent.registration()["posture"]["details"]["swarmRole"].clone();
    assert_eq!(role, json!("manager"));

    // A host whose engine is a swarm's worker is a host like any other.
    is_in_control(json!(false))?;
    for kind in [AiResourceType::DockerHost, AiResourceType::PodmanHost] {
        let agent = agent_of(kind);
        agent.look().await;
        assert_eq!(agent.held_back().await, None, "{kind:?}");
        let posture = agent.registration()["posture"].clone();
        assert_eq!(posture["reachable"], json!(true), "{posture}");
        assert_eq!(posture["details"]["swarmRole"], json!("worker"));
    }
    Ok(())
}
