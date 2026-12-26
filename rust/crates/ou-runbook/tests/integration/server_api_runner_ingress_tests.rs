//! The Runner ingress (`/runner-ingest/*`) against Node's
//! `packages/App/FeatureSet/Runbook/API/RunnerIngress.ts`.

use crate::server_api_operator_tests::refusal;
use axum::{
    body::Body,
    http::{Method, Request, StatusCode},
    Router,
};
use chrono::{DateTime, Utc};
use http_body_util::BodyExt as _;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_runbook::{
    build_router, AiCommandQuotaKind, InMemoryRunbookQueue, RegisteredRunner,
    RunbookExecutionEngine, RunbookServerState, RunbookStepType, RunbookVariableRecord,
    RunnerCapabilitySet, RunnerConnectionStatus, RunnerJobOrigin, RunnerJobStatus,
    KUBECTL_SCRIPT_NEEDS_NEWER_RUNNER, REMOVED_CREDENTIAL_STEP_REFUSAL,
    SSH_HOST_KEY_NEEDS_NEWER_RUNNER,
};
use ou_runtime::fleet_logs::{this_process, Line, Sender};
use ou_runtime::log_level::RaisedLogLevel;
use ou_testkit::CapturedLog;
use serde_json::{json, Value};
use std::error::Error;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Ingress {
    app: Router,
    state: Arc<RunbookServerState>,
    /// Where the raised log levels are kept.
    raised_log_levels: Arc<LocalCacheBackend>,
    engine: Arc<RunbookExecutionEngine>,
    #[allow(dead_code)]
    queue: Arc<InMemoryRunbookQueue>,
    project_id: Uuid,
}

impl Ingress {
    fn new() -> Self {
        let (engine, queue) = RunbookExecutionEngine::in_memory();
        let engine = Arc::new(engine);
        let raised_log_levels = Arc::new(LocalCacheBackend::new(64));
        let state = Arc::new(
            RunbookServerState::new(engine.clone())
                .with_raised_log_levels(Arc::clone(&raised_log_levels) as Arc<dyn CacheBackend>),
        );
        Self {
            app: build_router(state.clone()),
            state,
            raised_log_levels,
            engine,
            queue,
            project_id: Uuid::new_v4(),
        }
    }

    /// A Runner of this project (or a global one), with `capabilities`.
    fn runner(&self, key: &str, is_global: bool, capabilities: RunnerCapabilitySet) -> Uuid {
        self.add_runner(key, is_global, false, capabilities, json!({}))
    }

    /// The in-cluster Runner the Kubernetes agent chart registers in `prod-eu`.
    fn kubernetes_agent_runner(&self, key: &str) -> Uuid {
        self.add_runner(key, false, true, caps(true, false, true), inside("prod-eu"))
    }

    fn add_runner(
        &self,
        key: &str,
        is_global: bool,
        is_kubernetes_agent: bool,
        capabilities: RunnerCapabilitySet,
        host_info: Value,
    ) -> Uuid {
        let id = Uuid::new_v4();
        self.state.upsert_runner(RegisteredRunner {
            id,
            project_id: if is_global {
                None
            } else {
                Some(self.project_id)
            },
            key: key.to_string(),
            is_global_runner: is_global,
            is_kubernetes_agent,
            cluster_identifier: None,
            capabilities,
            version: None,
            host_info,
            takes_code_fixes: None,
            connection_status: RunnerConnectionStatus::Disconnected,
            last_alive: None,
            diagnostic_log_lines: Vec::new(),
        });
        id
    }

    /// A job of `origin` and `step_type` waiting for `runner` (for any
    /// global Runner when `None`), a kubectl command one for `prod-eu`.
    fn job(
        &self,
        runner: Option<Uuid>,
        origin: RunnerJobOrigin,
        step_type: RunbookStepType,
    ) -> Result<Uuid, Box<dyn Error>> {
        let cluster = (step_type == RunbookStepType::Kubectl).then_some("prod-eu");
        self.job_for(runner, origin, step_type, cluster)
    }

    fn job_for(
        &self,
        runner: Option<Uuid>,
        origin: RunnerJobOrigin,
        step_type: RunbookStepType,
        cluster: Option<&str>,
    ) -> Result<Uuid, Box<dyn Error>> {
        let job = self.engine.enqueue_ai_job(
            self.project_id,
            origin,
            step_type,
            AiCommandQuotaKind::AiInvestigationKubectl,
            "s1".to_string(),
            String::new(),
            json!({}),
            runner,
            None,
            None,
            cluster.map(str::to_string),
            None,
            30_000,
            Utc::now(),
        )?;
        Ok(job.job_id)
    }

    /// A job of `origin` and `step_type` for `runner`, with `payload`.
    fn job_with(
        &self,
        runner: Uuid,
        origin: RunnerJobOrigin,
        step_type: RunbookStepType,
        payload: Value,
    ) -> Result<Uuid, Box<dyn Error>> {
        let job = self.engine.enqueue_ai_job(
            self.project_id,
            origin,
            step_type,
            AiCommandQuotaKind::AiRemediation,
            "s1".to_string(),
            String::new(),
            payload,
            Some(runner),
            None,
            None,
            None,
            None,
            30_000,
            Utc::now(),
        )?;
        Ok(job.job_id)
    }

    /// Why job `id` failed, once it has.
    fn failure(&self, id: Uuid) -> Option<String> {
        self.engine
            .get_job(id)
            .filter(|job| job.status == RunnerJobStatus::Failed)
            .and_then(|job| job.result)
            .and_then(|result| result.error_message)
    }

    /// What `/runner-ingest/claim-next-job` answers Runner `id` asking with `body`.
    async fn claim(
        &self,
        id: Uuid,
        key: &str,
        body: Value,
    ) -> Result<(StatusCode, Value), Box<dyn Error>> {
        self.post("/runner-ingest/claim-next-job", with_auth(id, key, body))
            .await
    }

    async fn post(
        &self,
        uri: &str,
        body: Value,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let request = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&body)?))?;
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)?
        };
        Ok((status, value))
    }
}

/// `extra` with Runner `id`'s credentials.
fn with_auth(id: Uuid, key: &str, extra: Value) -> Value {
    let mut body = json!({ "agentId": id.to_string(), "agentKey": key });
    if let (Some(body), Some(extra)) = (body.as_object_mut(), extra.as_object()) {
        body.extend(extra.clone());
    }
    body
}

/// What a Runner in a pod of `cluster` says of its machine.
fn inside(cluster: &str) -> Value {
    json!({ "kubernetes": { "inCluster": true, "clusterIdentifier": cluster } })
}

fn caps(runbooks: bool, code_fixes: bool, ai_commands: bool) -> RunnerCapabilitySet {
    RunnerCapabilitySet {
        can_run_runbooks: runbooks,
        can_run_code_fix_tasks: code_fixes,
        can_run_ai_commands: ai_commands,
    }
}

#[tokio::test]
async fn a_heartbeat_records_the_version_the_runner_sends_as_agent_version() -> TestResult {
    let ingress = Ingress::new();
    let id = ingress.runner("rk", false, caps(true, false, false));
    let auth = |extra: Value| with_auth(id, "rk", extra);

    let (status, _) = ingress
        .post(
            "/runner-ingest/heartbeat",
            auth(json!({ "agentVersion": "18.8.0", "hostInfo": { "hostname": "runner-1" } })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let runner = ingress.state.get_runner(id).ok_or("runner gone")?;
    assert_eq!(runner.version.as_deref(), Some("18.8.0"));
    assert_eq!(runner.host_info, json!({ "hostname": "runner-1" }));
    assert_eq!(runner.connection_status, RunnerConnectionStatus::Connected);
    assert!(runner.last_alive.is_some());
    assert_eq!(
        ingress.engine.get_runner_status(id),
        Some(RunnerConnectionStatus::Connected)
    );

    // `version` is not Node's field, an empty version is none, and host
    // information that is not an object is not kept: what was known stays.
    let (status, _) = ingress
        .post(
            "/runner-ingest/heartbeat",
            auth(json!({ "version": "1.0.0", "hostInfo": "runner-2" })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = ingress
        .post(
            "/runner-ingest/heartbeat",
            auth(json!({ "agentVersion": "" })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let runner = ingress.state.get_runner(id).ok_or("runner gone")?;
    assert_eq!(runner.version.as_deref(), Some("18.8.0"));
    assert_eq!(runner.host_info, json!({ "hostname": "runner-1" }));
    Ok(())
}

const STEP_TYPES_NOT_A_LIST: &str = "stepTypes must be an array of runner step types.";

fn not_a_runner_step_type(got: &str) -> String {
    format!(
        "stepTypes may only name runner step types (JavaScript, Bash, SSH, Kubernetes, Kubectl, McpProxy); got {got}."
    )
}

#[tokio::test]
async fn a_runner_is_served_the_work_its_capabilities_allow_not_what_it_asks() -> TestResult {
    let ingress = Ingress::new();

    // Runs AI commands only: served one without naming it.
    let ai_only = ingress.runner("ai", false, caps(false, false, true));
    let command = ingress.job(
        Some(ai_only),
        RunnerJobOrigin::AiRemediation,
        RunbookStepType::Bash,
    )?;
    let (status, body) = ingress.claim(ai_only, "ai", json!({})).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["job"]["jobId"], json!(command));

    // Runs runbooks only: an origins list naming AI work is not read.
    let runbooks_only = ingress.runner("rb", false, caps(true, false, false));
    let ai = ingress.job(
        Some(runbooks_only),
        RunnerJobOrigin::AiRemediation,
        RunbookStepType::Kubectl,
    )?;
    let step = ingress.job(
        Some(runbooks_only),
        RunnerJobOrigin::Runbook,
        RunbookStepType::Bash,
    )?;
    let (status, body) = ingress
        .claim(
            runbooks_only,
            "rb",
            json!({ "allowedOrigins": ["AiRemediation"] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["job"]["jobId"], json!(step));
    let (status, body) = ingress.claim(runbooks_only, "rb", json!({})).await?;
    assert_eq!((status, body), (StatusCode::OK, json!({ "job": null })));
    assert!(ingress
        .engine
        .get_job(ai)
        .is_some_and(|job| job.claimed_at.is_none()));

    // Allowed nothing: no work, whatever the claim says.
    let revoked = ingress.runner("off", false, caps(false, true, false));
    let (status, body) = ingress
        .claim(revoked, "off", json!({ "stepTypes": "Bash" }))
        .await?;
    assert_eq!((status, body), (StatusCode::OK, json!({ "job": null })));
    Ok(())
}

#[tokio::test]
async fn the_step_types_a_runner_asks_for_must_be_runner_step_types() -> TestResult {
    let ingress = Ingress::new();
    let id = ingress.runner("rk", false, caps(true, false, false));
    let global = ingress.runner("gk", true, caps(true, false, false));
    let bash = ingress.job(Some(id), RunnerJobOrigin::Runbook, RunbookStepType::Bash)?;

    for (runner, key) in [(id, "rk"), (global, "gk")] {
        for (step_types, message) in [
            (json!("Bash"), STEP_TYPES_NOT_A_LIST.to_string()),
            (json!({ "0": "Bash" }), STEP_TYPES_NOT_A_LIST.to_string()),
            (
                json!(["Bash", "Manual"]),
                not_a_runner_step_type("\"Manual\""),
            ),
            (
                json!(["ResourceCommand"]),
                not_a_runner_step_type("\"ResourceCommand\""),
            ),
            (json!(["Bash", 7]), not_a_runner_step_type("7")),
            (
                json!([{ "type": "Bash" }]),
                not_a_runner_step_type("{\"type\":\"Bash\"}"),
            ),
        ] {
            let (status, body) = ingress
                .claim(runner, key, json!({ "stepTypes": step_types }))
                .await?;
            assert_eq!(
                (status, body),
                (StatusCode::BAD_REQUEST, refusal(&message)),
                "{step_types}"
            );
        }
    }

    // Asking for other types leaves the Bash step waiting; asking for none
    // in particular, or for it more than once, is served it.
    let (status, body) = ingress
        .claim(id, "rk", json!({ "stepTypes": ["SSH", "Kubectl"] }))
        .await?;
    assert_eq!((status, body), (StatusCode::OK, json!({ "job": null })));
    let (status, body) = ingress
        .claim(id, "rk", json!({ "stepTypes": ["Bash", "Bash"] }))
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["job"]["jobId"], json!(bash));
    let again = ingress.job(Some(id), RunnerJobOrigin::Runbook, RunbookStepType::Bash)?;
    let (status, body) = ingress
        .claim(id, "rk", json!({ "stepTypes": null }))
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["job"]["jobId"], json!(again));
    Ok(())
}

#[tokio::test]
async fn the_kubernetes_agent_runner_is_served_kubectl_only() -> TestResult {
    let ingress = Ingress::new();
    let agent = ingress.kubernetes_agent_runner("ka");
    let bash = ingress.job(Some(agent), RunnerJobOrigin::Runbook, RunbookStepType::Bash)?;
    let ssh = ingress.job(
        Some(agent),
        RunnerJobOrigin::AiRemediation,
        RunbookStepType::Ssh,
    )?;

    // Never a shell, however old or misbuilt the binary asking.
    let (status, body) = ingress.claim(agent, "ka", json!({})).await?;
    assert_eq!((status, body), (StatusCode::OK, json!({ "job": null })));
    let (status, body) = ingress
        .claim(agent, "ka", json!({ "stepTypes": ["Bash", "SSH"] }))
        .await?;
    assert_eq!((status, body), (StatusCode::OK, json!({ "job": null })));
    for job in [bash, ssh] {
        assert!(ingress
            .engine
            .get_job(job)
            .is_some_and(|job| job.claimed_at.is_none()));
    }

    let kubectl = ingress.job(
        Some(agent),
        RunnerJobOrigin::AiInvestigation,
        RunbookStepType::Kubectl,
    )?;
    let (status, body) = ingress.claim(agent, "ka", json!({})).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["job"]["jobId"], json!(kubectl));
    Ok(())
}

/// A kubectl command runs with what the Runner's pod may do, so only the in-cluster Runner of
/// the very cluster it is for is handed it (`getInClusterKubectlRefusal`), however either wrote
/// the cluster's name. On any other it would change another cluster.
#[tokio::test]
async fn a_kubectl_command_goes_only_to_the_runner_of_its_cluster() -> TestResult {
    let ingress = Ingress::new();
    let outside = "This kubectl command can only run on the in-cluster Runner of its cluster, and this Runner is not one, so it was not run. OneUptime AI reaches a cluster through its Kubernetes AI agent, which the Kubernetes agent chart installs.";
    let of_another = |its_own: &str| {
        format!("This kubectl command is for cluster \"prod-eu\" but this Runner is the in-cluster Runner of {its_own}, so it was not run. Install the Kubernetes AI agent on cluster \"prod-eu\".")
    };
    let near = json!({ "kubernetes": { "inCluster": false, "clusterIdentifier": "prod-eu" } });
    let cases = [
        (inside(" Prod-EU "), Some("prod-eu"), None),
        (json!({}), Some("prod-eu"), Some(outside.to_string())),
        (near, Some("prod-eu"), Some(outside.to_string())),
        (
            inside("prod-eu"),
            None,
            Some("This kubectl command does not name the cluster it is for, so it cannot be matched to this in-cluster Runner. It was not run.".to_string()),
        ),
        (inside("prod-us"), Some("prod-eu"), Some(of_another("cluster \"prod-us\""))),
        (inside(" "), Some("prod-eu"), Some(of_another("an unnamed cluster"))),
    ];
    for (host_info, cluster, refusal) in cases {
        let case = format!("{host_info} {cluster:?}");
        let key = Uuid::new_v4().to_string();
        let runner = ingress.add_runner(&key, false, false, caps(false, false, true), host_info);
        let job = ingress.job_for(
            Some(runner),
            RunnerJobOrigin::AiInvestigation,
            RunbookStepType::Kubectl,
            cluster,
        )?;
        let (status, body) = ingress.claim(runner, &key, json!({})).await?;
        assert_eq!(status, StatusCode::OK, "{case}");
        let handed = refusal.is_none().then(|| job.to_string());
        assert_eq!(body["job"]["jobId"].as_str(), handed.as_deref(), "{case}");
        assert_eq!(ingress.failure(job), refusal, "{case}");
    }
    Ok(())
}

#[tokio::test]
async fn a_global_runner_is_served_global_steps_while_it_runs_runbooks() -> TestResult {
    let ingress = Ingress::new();
    let paused = ingress.runner("gp", true, caps(false, true, false));
    let global = ingress.runner("gk", true, caps(true, true, false));
    let step = ingress.job(None, RunnerJobOrigin::Runbook, RunbookStepType::JavaScript)?;

    let (status, body) = ingress.claim(paused, "gp", json!({})).await?;
    assert_eq!((status, body), (StatusCode::OK, json!({ "job": null })));
    let (status, body) = ingress
        .claim(global, "gk", json!({ "stepTypes": ["Bash"] }))
        .await?;
    assert_eq!((status, body), (StatusCode::OK, json!({ "job": null })));
    let (status, body) = ingress
        .claim(global, "gk", json!({ "stepTypes": ["JavaScript", "Bash"] }))
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["job"]["jobId"], json!(step));
    Ok(())
}

#[tokio::test]
async fn every_runner_route_refuses_a_caller_it_cannot_authenticate() -> TestResult {
    let ingress = Ingress::new();
    let job = Uuid::new_v4();
    for uri in [
        "/runner-ingest/claim-next-job".to_string(),
        format!("/runner-ingest/job/{job}/heartbeat"),
        format!("/runner-ingest/job/{job}/result"),
        "/runner-ingest/disconnect".to_string(),
    ] {
        let (status, body) = ingress.post(&uri, json!({})).await?;
        assert_eq!(
            (status, body),
            (
                StatusCode::BAD_REQUEST,
                refusal("agentId or agentKey is missing")
            ),
            "{uri}"
        );
    }
    Ok(())
}

/// OneUptime Health shows them. The heartbeats are those of Node's Runner, which sends a stack
/// with an error it caught.
#[tokio::test]
async fn what_a_global_runner_logged_is_kept_and_nothing_of_a_projects_own() -> TestResult {
    let ingress = Ingress::new();
    let marker = Uuid::new_v4().simple().to_string();
    let at = DateTime::from_timestamp_millis(Utc::now().timestamp_millis()).ok_or("now")?;
    for (is_global, host) in [(false, "of-a-project"), (true, "global")] {
        let id = ingress.runner("key", is_global, caps(true, true, false));
        let line = |level: &str, message: &str, more: [Value; 2]| {
            json!({ "time": at.to_rfc3339(), "level": level, "message": message,
                    "reference": more[0], "stack": more[1] })
        };
        let host = format!("{host}-{marker}");
        let heartbeat = json!({
            "agentVersion": "18.7.6",
            "hostInfo": { "hostname": host },
            "recentLogLines": { "hostname": host, "lines": [
                line("WARN", "A step was refused, password=for-nobody", [json!(null), json!(null)]),
                line("ERROR", "It failed", [json!("1a2b3c4d"), json!("Error: It failed")]),
            ] },
        });
        let (status, _) = ingress
            .post("/runner-ingest/heartbeat", with_auth(id, "key", heartbeat))
            .await?;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = ingress
            .post("/runner-ingest/heartbeat", with_auth(id, "key", json!({})))
            .await?;
        assert_eq!(status, StatusCode::OK, "without any");
    }

    // The heartbeats are answered before the lines are kept.
    let kept = || {
        let of_a_runner = |line: &Arc<Line>| {
            let sender = line.sent_by.as_ref();
            sender.is_some_and(|sender| sender.replica.ends_with(&marker))
        };
        let mut kept = this_process().lines();
        kept.retain(of_a_runner);
        kept
    };
    for _ in 0..100 {
        if kept().is_empty() {
            tokio::task::yield_now().await;
        }
    }
    let of_the_global_one = |level: &'static str, text: &str, more: [Option<&str>; 2]| {
        let [reference, stack] = more.map(|text| text.map(str::to_string));
        Arc::new(Line {
            at,
            level,
            text: text.to_string(),
            reference,
            sent_by: Some(Sender {
                role: "runner",
                replica: format!("global-{marker}"),
                stack,
            }),
        })
    };
    let refused = "A step was refused, password=[REDACTED]";
    assert_eq!(
        kept(),
        [
            of_the_global_one("WARN", refused, [None, None]),
            of_the_global_one(
                "ERROR",
                "It failed",
                [Some("1a2b3c4d"), Some("Error: It failed")]
            ),
        ]
    );
    Ok(())
}

/// A Runner in a container of the Runbook Agent, the Runner's name before version 12, is served
/// at that agent's address. Whoever runs the server finds each one in the log, once, with what to
/// start in its place.
#[tokio::test]
async fn a_runner_of_the_retired_image_is_served_and_named_in_the_log_once() -> TestResult {
    let ingress = Ingress::new();
    let runners: Vec<Uuid> = (0..1_001)
        .map(|_| ingress.runner("rk", false, caps(true, false, false)))
        .collect();
    let (first, last) = (runners[0], runners[1_000]);
    let log = CapturedLog::default();
    let _listening = log.listen();
    let warnings = || {
        let mut lines = log.lines();
        lines.retain(|line| line.starts_with("WARN Runbook Agent "));
        lines
    };
    let asked = |route: &'static str, body: Value| {
        let ingress = &ingress;
        async move { ingress.post(&format!("/{route}"), body).await }
    };

    // Whoever is refused is not named, and neither is a Runner at today's address.
    for refused in [
        json!({ "agentId": "old-agent", "agentKey": "rk" }),
        with_auth(Uuid::new_v4(), "rk", json!({})),
        with_auth(first, "another-key", json!({})),
    ] {
        let (status, _) = asked("runbook-agent-ingest/heartbeat", refused).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    let (status, _) = asked("runner-ingest/heartbeat", with_auth(first, "rk", json!({}))).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(warnings(), Vec::<String>::new());

    // Its first request names it, and none of the later ones does.
    for route in [
        "runbook-agent-ingest/heartbeat",
        "runbook-agent-ingest/claim-next-job",
        "runbook-agent-ingest/heartbeat",
        "runbook-agent-ingest/disconnect",
    ] {
        let (status, answer) = asked(route, with_auth(first, "rk", json!({}))).await?;
        assert_eq!(status, StatusCode::OK, "{route}: {answer}");
    }
    let named = warnings();
    let [line] = named.as_slice() else {
        return Err(format!("not one line: {named:?}").into());
    };
    for said in [
        first.to_string().as_str(),
        "oneuptime/runner",
        "ONEUPTIME_RUNNER_ID",
        "ONEUPTIME_RUNNER_KEY",
        "both stay the same",
    ] {
        assert!(line.contains(said), "{said}: {line}");
    }

    // The server remembers a thousand. With one more, it names the first of them again.
    for runner in &runners {
        asked(
            "runbook-agent-ingest/heartbeat",
            with_auth(*runner, "rk", json!({})),
        )
        .await?;
    }
    assert_eq!(warnings().len(), 1_001);
    for runner in [last, first] {
        asked(
            "runbook-agent-ingest/heartbeat",
            with_auth(runner, "rk", json!({})),
        )
        .await?;
    }
    let again = warnings().split_off(1_001);
    assert_eq!(again.len(), 1, "{again:?}");
    assert!(again[0].contains(&first.to_string()), "{again:?}");
    Ok(())
}

#[tokio::test]
async fn a_heartbeat_tells_a_runner_what_node_tells_it() -> TestResult {
    let ingress = Ingress::new();
    let project = ingress.runner("rk", false, caps(true, false, true));
    let global = ingress.runner("gk", true, caps(true, true, true));
    let heartbeat = |id: Uuid, key: &'static str| {
        ingress.post("/runner-ingest/heartbeat", with_auth(id, key, json!({})))
    };
    let project_answer = json!({
        "status": "ok",
        "capabilities": { "canRunRunbooks": true, "canRunCodeFixTasks": false, "canRunAiCommands": true },
    });

    // A project's Runner: its capabilities, and nothing about global work.
    let (status, body) = heartbeat(project, "rk").await?;
    assert_eq!((status, body), (StatusCode::OK, project_answer.clone()));

    // A global Runner: told it is one, what it runs, never AI commands, and
    // a log level only while one is raised.
    let mut global_answer = json!({
        "status": "ok",
        "isGlobalRunner": true,
        "globalStepTypes": ["JavaScript"],
        "capabilities": { "canRunRunbooks": true, "canRunCodeFixTasks": true, "canRunAiCommands": false },
    });
    let (status, body) = heartbeat(global, "gk").await?;
    assert_eq!((status, body), (StatusCode::OK, global_answer.clone()));
    // A master admin raises the global Runner's level: the answer carries the
    // raise as Node's `answerFor` does, without who raised it.
    let raise = RaisedLogLevel::new("runner", "DEBUG", Utc::now(), 30, Some("admin".to_string()));
    ingress
        .raised_log_levels
        .set(
            "log-level-runner",
            serde_json::to_string(&raise)?,
            std::time::Duration::from_secs(1_800),
        )
        .await?;
    global_answer["raisedLogLevel"] = json!({
        "service": "runner",
        "level": "DEBUG",
        "raisedAt": raise.raised_at,
        "until": raise.until,
        "raisedByUserId": null,
    });
    let (status, body) = heartbeat(global, "gk").await?;
    assert_eq!((status, body), (StatusCode::OK, global_answer));
    let (status, body) = heartbeat(project, "rk").await?;
    assert_eq!((status, body), (StatusCode::OK, project_answer));
    Ok(())
}

/// An SSH step that names the machine's host keys (its Host key field) is
/// never handed to a Runner that does not say it checks them: Node's
/// `RunnerIngress` fails it, saying to update the Runner, as an older one
/// would sign in without checking. One that names none, a step OneUptime AI
/// composed, or one with a runbook credential is not gated.
#[tokio::test]
async fn a_pinned_ssh_step_is_handed_only_to_a_runner_that_checks_host_keys() -> TestResult {
    let ingress = Ingress::new();
    let old = ingress.runner("old-runner-key", false, caps(true, false, true));
    let new = ingress.runner("new-runner-key", false, caps(true, false, true));
    ingress
        .engine
        .upsert_runbook_variable(RunbookVariableRecord {
            id: Uuid::new_v4(),
            project_id: ingress.project_id,
            runbook_id: None,
            name: "DB_KEY".to_string(),
            is_secret: true,
            value: None,
            secret_value: Some("ssh-secret-password".to_string()),
            is_available_to_global_runners: false,
            allow_all_project_runners: false,
            runner_ids: vec![old, new],
        });
    let old_features = json!({ "features": ["kubectl-script", "mcp-proxy"] });
    let new_features = json!({ "features": ["kubectl-script", "ssh-host-key", "mcp-proxy"] });
    let pinned = |host_key: Value| {
        json!({
            "host": "db.internal",
            "username": "ops",
            "signIn": "{{global.variables.DB_KEY}}",
            "script": "uptime",
            "hostKey": host_key,
        })
    };
    let fingerprint = json!("SHA256:nThbg6kXUpJWGl7E1IGOCspRomTxdCARLviKw6E5SY8");

    // An older Runner: the step is failed with Node's words, not handed.
    let job = ingress.job_with(
        old,
        RunnerJobOrigin::Runbook,
        RunbookStepType::Ssh,
        pinned(fingerprint.clone()),
    )?;
    let (status, body) = ingress
        .claim(old, "old-runner-key", old_features.clone())
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "job": null }));
    assert_eq!(
        ingress.failure(job).as_deref(),
        Some(SSH_HOST_KEY_NEEDS_NEWER_RUNNER)
    );
    assert_eq!(
        SSH_HOST_KEY_NEEDS_NEWER_RUNNER,
        "This SSH step checks the machine's host key, and this Runner is too old to check one, so it was not run. Update the Runner to your server's version (pull its image again and restart it), then run the runbook again."
    );

    // A Runner that checks host keys is handed the same step with built SSH credential + pinned hostKeys.
    let job = ingress.job_with(
        new,
        RunnerJobOrigin::Runbook,
        RunbookStepType::Ssh,
        pinned(fingerprint.clone()),
    )?;
    let (_, body) = ingress
        .claim(new, "new-runner-key", new_features.clone())
        .await?;
    assert_eq!(body["job"]["jobId"], json!(job.to_string()));
    assert_eq!(body["job"]["credential"]["credentialType"], json!("SSH"));
    assert_eq!(
        body["job"]["credential"]["hostKeys"][0]["fingerprint"],
        fingerprint
    );

    // What Node's `hasSshHostKeys(String(hostKey || ""))` reads as pinning
    // keys, and what it does not.
    for (host_key, gated) in [
        (json!("\u{85}"), true),
        (json!(5), true),
        (json!(true), true),
        (json!({ "a": 1 }), true),
        (json!(["", null]), true),
        (json!("  \n"), false),
        (json!("\u{feff}"), false),
        (json!(0), false),
        (json!(false), false),
        (json!([]), false),
        (json!([null]), false),
        (Value::Null, false),
    ] {
        let job = ingress.job_with(
            old,
            RunnerJobOrigin::Runbook,
            RunbookStepType::Ssh,
            pinned(host_key.clone()),
        )?;
        let (_, body) = ingress
            .claim(old, "old-runner-key", old_features.clone())
            .await?;
        if gated {
            assert_eq!(body, json!({ "job": null }), "{host_key}");
            assert_eq!(
                ingress.failure(job).as_deref(),
                Some(SSH_HOST_KEY_NEEDS_NEWER_RUNNER),
                "{host_key}"
            );
        } else {
            assert_eq!(body["job"]["jobId"], json!(job.to_string()), "{host_key}");
        }
    }

    // Not a runbook's step that takes variables: AI remediation is not gated, and a step with
    // a removed runbook credential fails with REMOVED_CREDENTIAL_STEP_REFUSAL instead of the host-key gate.
    let job = ingress.job_with(
        old,
        RunnerJobOrigin::AiRemediation,
        RunbookStepType::Ssh,
        pinned(fingerprint.clone()),
    )?;
    let (_, body) = ingress
        .claim(old, "old-runner-key", old_features.clone())
        .await?;
    assert_eq!(body["job"]["jobId"], json!(job.to_string()));

    let mut with_credential = pinned(fingerprint.clone());
    with_credential["credentialId"] = json!("4c7f0a52-0000-4000-8000-000000000000");
    let job = ingress.job_with(
        old,
        RunnerJobOrigin::Runbook,
        RunbookStepType::Ssh,
        with_credential,
    )?;
    let (_, body) = ingress
        .claim(old, "old-runner-key", old_features.clone())
        .await?;
    assert_eq!(body, json!({ "job": null }));
    assert_eq!(
        ingress.failure(job).as_deref(),
        Some(REMOVED_CREDENTIAL_STEP_REFUSAL)
    );
    // A credential id that is not text is no runbook credential to Node's
    // `jobUsesRunbookVariables`: gated.
    let mut numbered = pinned(fingerprint);
    numbered["credentialId"] = json!(5);
    let job = ingress.job_with(
        old,
        RunnerJobOrigin::Runbook,
        RunbookStepType::Ssh,
        numbered,
    )?;
    let (_, body) = ingress.claim(old, "old-runner-key", old_features).await?;
    assert_eq!(body, json!({ "job": null }));
    assert_eq!(
        ingress.failure(job).as_deref(),
        Some(SSH_HOST_KEY_NEEDS_NEWER_RUNNER)
    );
    Ok(())
}

/// A kubectl step that runs a script (`Kubernetes`) is failed on a Runner
/// that does not say it runs one, in Node's words; the Kubernetes agent's
/// in-cluster kubectl (`Kubectl`) is not gated.
#[tokio::test]
async fn a_kubectl_script_step_is_handed_only_to_a_runner_that_runs_one() -> TestResult {
    let ingress = Ingress::new();
    let runner = ingress.runner("old-runner-key", false, caps(true, false, true));
    let job = ingress.job_with(
        runner,
        RunnerJobOrigin::Runbook,
        RunbookStepType::Kubernetes,
        json!({ "script": "kubectl get pods", "kubeconfig": "{{global.variables.KUBECONFIG}}" }),
    )?;
    let (_, body) = ingress
        .claim(
            runner,
            "old-runner-key",
            json!({ "features": ["ssh-host-key"] }),
        )
        .await?;
    assert_eq!(body, json!({ "job": null }));
    assert_eq!(
        ingress.failure(job).as_deref(),
        Some(KUBECTL_SCRIPT_NEEDS_NEWER_RUNNER)
    );
    assert_eq!(
        KUBECTL_SCRIPT_NEEDS_NEWER_RUNNER,
        "This kubectl step runs a script, and this Runner is too old to run one, so it was not run. Update the Runner to your server's version (pull its image again and restart it), then run the runbook again."
    );
    let job = ingress.job_with(
        runner,
        RunnerJobOrigin::Runbook,
        RunbookStepType::Kubernetes,
        json!({ "script": "kubectl get pods" }),
    )?;
    let (_, body) = ingress
        .claim(
            runner,
            "old-runner-key",
            json!({ "features": ["kubectl-script"] }),
        )
        .await?;
    assert_eq!(body["job"]["jobId"], json!(job.to_string()));
    Ok(())
}
