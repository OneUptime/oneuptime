//! Unit & HTTP integration tests for `ou_runbook::runner_runtime`.

use axum::{
    body::Body,
    http::{Method, Request, StatusCode},
    response::IntoResponse,
    routing::post,
    Json, Router,
};
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt as _;
use ou_config::EnvSource;
use ou_db_pg::InteractionProps;
use ou_http_kit::TrustRoots;
use ou_runbook::runner_runtime::{DefaultJsStepEvaluator, JsStepEvaluator as _};
use ou_runbook::{
    build_metrics_router, build_router, is_retryable_ingest_status, resolve_effective_capabilities,
    result_submit_backoff, run_claimed_job_lifecycle, truncate_bytes, ClaimedRunnerJob,
    CodeFixBackendClient, JobHeartbeatOutcome, KubectlPosture, RegisteredRunner, Runbook,
    RunbookExecutionEngine, RunbookExecutionStatus, RunbookServerState, RunbookStep,
    RunbookStepType, RunbookTriggerType, RunnerCapabilitySet, RunnerConfig, RunnerConnectionStatus,
    RunnerHeartbeatReply, RunnerIngestClient, RunnerJobOrigin, RunnerJobResult,
    RunnerLocalCapabilityOverrides, RunnerMetricsState, RunnerRuntime, RunnerStepExecutor,
    SandboxRuntimeMode, StartRunbookRequest, MAX_BASH_OUTPUT_BYTES,
};
use ou_runtime::log_level::{LogLevelSwitch, RaisedLogLevel};
use ou_runtime::testing::port_of_its_own;
use ou_testkit::block_on_a_server_thread;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt as _;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tower::ServiceExt as _;
use tracing::level_filters::LevelFilter;
use uuid::Uuid;

#[test]
fn runner_config_parsing_and_narrow_only_capability_intersection(
) -> Result<(), Box<dyn std::error::Error>> {
    // Defaults
    let def = RunnerConfig::from_env(&EnvSource::new())?;
    assert_eq!(def.oneuptime_url, "");
    assert_eq!(def.concurrency, 1);
    assert_eq!(def.metrics_port, 3875);
    assert_eq!(def.poll_interval_ms, 5_000);
    assert_eq!(def.heartbeat_interval_ms, 60_000);
    assert_eq!(def.job_heartbeat_interval_ms, 10_000);
    assert!(def.mcp_stdio_allowlist.is_empty()); // fail-closed empty default!
    assert_eq!(def.sandbox_mode, SandboxRuntimeMode::Host);
    assert!(def.takes_code_fixes());
    assert!(def.validate_for_run().is_err());

    // Full overrides
    let mut env = EnvSource::new();
    env.set("ONEUPTIME_URL", "https://status.example.com");
    env.set(
        "ONEUPTIME_RUNNER_ID",
        "22222222-2222-2222-2222-222222222222",
    );
    env.set("ONEUPTIME_RUNNER_KEY", "secret-runner-key");
    env.set("ONEUPTIME_RUNNER_CONCURRENCY", "4");
    env.set("ONEUPTIME_RUNNER_POLL_INTERVAL_MS", "2500");
    env.set("ONEUPTIME_RUNNER_HEARTBEAT_INTERVAL_MS", "30000");
    env.set("ONEUPTIME_RUNNER_JOB_HEARTBEAT_INTERVAL_MS", "5000");
    env.set("PORT", "4000");
    env.set("ONEUPTIME_RUNNER_ENABLE_RUNBOOKS", "true");
    env.set("ONEUPTIME_RUNNER_ENABLE_CODE_FIXES", "false");
    env.set("ONEUPTIME_RUNNER_ENABLE_AI_COMMANDS", "true");
    env.set("ONEUPTIME_RUNNER_MCP_STDIO_ALLOWLIST", "mcp-a, mcp-b");
    env.set("ONEUPTIME_RUNNER_SANDBOX_MODE", "gvisor");
    env.set("ONEUPTIME_KUBECTL_ALLOW_WRITES", "true");
    env.set("ONEUPTIME_KUBECTL_ALLOW_NODE_OPERATIONS", "true");
    env.set("ONEUPTIME_KUBECTL_WRITE_NAMESPACES", "payments,checkout");
    env.set("ONEUPTIME_RUNNER_POD_NAMESPACE", "oneuptime");
    env.set("ONEUPTIME_RUNNER_IS_GLOBAL", "false");
    env.set("ONEUPTIME_KUBERNETES_AGENT_MODE", "false");
    env.set("ONEUPTIME_KUBERNETES_CLUSTER_NAME", "prod-eks");

    let cfg = RunnerConfig::from_env(&env)?;
    assert_eq!(cfg.concurrency, 4);
    assert_eq!(cfg.metrics_port, 4000);
    assert_eq!(cfg.sandbox_mode, SandboxRuntimeMode::GVisor);
    assert_eq!(cfg.mcp_stdio_allowlist, vec!["mcp-a", "mcp-b"]);
    assert!(cfg.kubectl_posture.allow_writes);
    assert!(cfg.kubectl_posture.allow_node_operations);
    assert_eq!(
        cfg.kubectl_posture.write_namespaces,
        vec!["payments", "checkout"]
    );
    assert_eq!(
        cfg.kubectl_posture.runner_pod_namespace.as_deref(),
        Some("oneuptime")
    );
    assert!(!cfg.takes_code_fixes());
    let (rid, rkey) = cfg.validate_for_run()?;
    assert_eq!(rid.to_string(), "22222222-2222-2222-2222-222222222222");
    assert_eq!(rkey, "secret-runner-key");

    // Invalid URL rejected
    let mut bad_env = EnvSource::new();
    bad_env.set("ONEUPTIME_URL", "not a url");
    assert!(RunnerConfig::from_env(&bad_env).is_err());

    // Narrow-only capability intersection: local true can NEVER widen server false!
    let server_restricted = RunnerCapabilitySet {
        can_run_runbooks: true,
        can_run_code_fix_tasks: false,
        can_run_ai_commands: false,
    };
    let local_all_true = RunnerLocalCapabilityOverrides {
        enable_runbooks: Some(true),
        enable_code_fixes: Some(true),
        enable_ai_commands: Some(true),
    };
    let eff = resolve_effective_capabilities(Some(server_restricted), local_all_true, false, false);
    assert!(eff.can_run_runbooks);
    assert!(!eff.can_run_code_fix_tasks);
    assert!(!eff.can_run_ai_commands);

    // Local false DOES narrow server true!
    let server_all_true = RunnerCapabilitySet {
        can_run_runbooks: true,
        can_run_code_fix_tasks: true,
        can_run_ai_commands: true,
    };
    let local_narrow = RunnerLocalCapabilityOverrides {
        enable_runbooks: Some(false),
        enable_code_fixes: Some(false),
        enable_ai_commands: Some(false),
    };
    let eff_narrow =
        resolve_effective_capabilities(Some(server_all_true), local_narrow, false, false);
    assert!(!eff_narrow.can_run_runbooks);
    assert!(!eff_narrow.can_run_code_fix_tasks);
    assert!(!eff_narrow.can_run_ai_commands);

    // Global Runner ALWAYS disables AI commands; K8s agent ALWAYS disables code fixes!
    let eff_global =
        resolve_effective_capabilities(Some(server_all_true), local_all_true, true, false);
    assert!(eff_global.can_run_runbooks);
    assert!(eff_global.can_run_code_fix_tasks);
    assert!(!eff_global.can_run_ai_commands);

    let eff_k8s =
        resolve_effective_capabilities(Some(server_all_true), local_all_true, false, true);
    assert!(!eff_k8s.can_run_code_fix_tasks);
    assert!(eff_k8s.can_run_ai_commands);

    // Legacy server fallback (None) keeps AI commands default-deny
    let eff_legacy = resolve_effective_capabilities(None, local_all_true, false, false);
    assert!(eff_legacy.can_run_runbooks);
    assert!(eff_legacy.can_run_code_fix_tasks);
    assert!(!eff_legacy.can_run_ai_commands);

    // Backoff schedule (0.5s, 1s, 2s, 4s, 8s, 8s) & retryable status checks
    assert_eq!(
        result_submit_backoff(0, 500, 8_000),
        Duration::from_millis(500)
    );
    assert_eq!(
        result_submit_backoff(1, 500, 8_000),
        Duration::from_millis(1_000)
    );
    assert_eq!(
        result_submit_backoff(2, 500, 8_000),
        Duration::from_millis(2_000)
    );
    assert_eq!(
        result_submit_backoff(3, 500, 8_000),
        Duration::from_millis(4_000)
    );
    assert_eq!(
        result_submit_backoff(4, 500, 8_000),
        Duration::from_millis(8_000)
    );
    assert_eq!(
        result_submit_backoff(5, 500, 8_000),
        Duration::from_millis(8_000)
    );
    assert!(is_retryable_ingest_status(
        StatusCode::INTERNAL_SERVER_ERROR
    ));
    assert!(is_retryable_ingest_status(StatusCode::REQUEST_TIMEOUT));
    assert!(is_retryable_ingest_status(StatusCode::TOO_MANY_REQUESTS));
    assert!(!is_retryable_ingest_status(StatusCode::BAD_REQUEST));

    // UTF-8 safe output truncation
    let trunc = truncate_bytes("héllo world", 4);
    assert!(trunc.contains("[output truncated]"));
    Ok(())
}

#[tokio::test]
async fn step_executors_bash_js_kubectl_and_mcp_proxy() -> Result<(), Box<dyn std::error::Error>> {
    let mut cfg = RunnerConfig::from_env(&EnvSource::new())?;
    cfg.kubectl_posture = KubectlPosture {
        allow_writes: false,
        allow_node_operations: false,
        write_namespaces: vec!["payments".to_string()],
        runner_pod_namespace: Some("oneuptime-agent".to_string()),
        ..KubectlPosture::default()
    };

    let mut base_env = BTreeMap::new();
    base_env.insert("PATH".to_string(), "/usr/bin:/bin".to_string());
    base_env.insert(
        "ONEUPTIME_RUNNER_KEY".to_string(),
        "runner-own-secret-123".to_string(),
    );
    base_env.insert(
        "ONEUPTIME_RUNNER_ID".to_string(),
        "runner-id-secret".to_string(),
    );
    base_env.insert(
        "ONEUPTIME_INGESTION_KEY".to_string(),
        "ingest-secret".to_string(),
    );
    base_env.insert("ONEUPTIME_SECRET".to_string(), "server-secret".to_string());
    base_env.insert("SAFE_TOOL_VAR".to_string(), "kept".to_string());

    let mut exec = RunnerStepExecutor::new(cfg.clone(), "runner-own-secret-123");
    exec.base_env_override = Some(base_env);
    // The dashboard granted this Runner AI commands.
    exec.standing.note_heartbeat(&RunnerHeartbeatReply {
        capabilities: Some(RunnerCapabilitySet {
            can_run_runbooks: true,
            can_run_code_fix_tasks: false,
            can_run_ai_commands: true,
        }),
        is_global_runner: None,
        raised_log_level: None,
    });

    // 1. Bash strips RunnerOwnEnvironment, injects ONEUPTIME_INPUT_* strictly via env,
    //    enforces 50 KiB cap, and scrubs secretValues + runnerKey!
    let bash_job = ClaimedRunnerJob {
        job_id: Uuid::new_v4(),
        runbook_execution_id: None,
        origin: RunnerJobOrigin::Runbook,
        step_id: "b1".to_string(),
        step_type: RunbookStepType::Bash,
        script: "echo host=$ONEUPTIME_INPUT_HOST trig=$ONEUPTIME_TRIGGER rk=$ONEUPTIME_RUNNER_KEY ik=$ONEUPTIME_INGESTION_KEY safe=$SAFE_TOOL_VAR sec=my-job-secret-val".to_string(),
        payload: json!({}),
        credential: None,
        inputs: json!({ "host": "web-01" }),
        trigger: Some("Webhook".to_string()),
        timeout_in_ms: 10_000,
        lease_expires_at: None,
        secret_values: vec!["my-job-secret-val".to_string()],
    };
    let bash_res = exec.execute(&bash_job).await;
    assert!(bash_res.success, "{bash_res:?}");
    assert!(bash_res.output.contains("host=web-01"));
    assert!(bash_res.output.contains("trig=Webhook"));
    assert!(bash_res.output.contains("rk= "));
    assert!(bash_res.output.contains("ik= "));
    assert!(bash_res.output.contains("safe=kept"));
    assert!(!bash_res.output.contains("my-job-secret-val"));
    assert!(bash_res.output.contains("sec=[REDACTED]"));

    // Bash 50 KiB output cap check
    let big_bash = ClaimedRunnerJob {
        script: format!(
            "python3 -c 'print(\"A\" * {})' 2>/dev/null || printf '%*s' {} '' | tr ' ' A",
            MAX_BASH_OUTPUT_BYTES + 2048,
            MAX_BASH_OUTPUT_BYTES + 2048
        ),
        ..bash_job.clone()
    };
    let big_res = exec.execute(&big_bash).await;
    assert!(big_res.success);
    assert!(big_res.output.contains("[output truncated]"));

    // 2. JavaScript step (Project & Global Runner public-only egress enforcement)
    let js_job = ClaimedRunnerJob {
        step_type: RunbookStepType::JavaScript,
        script: "return args.inputs.host;".to_string(),
        ..bash_job.clone()
    };
    // The script runs: its logs, then what it returned, as Node reports them.
    let js_res = exec.execute(&js_job).await;
    assert_eq!(
        js_res,
        RunnerJobResult {
            success: true,
            output: "Return: web-01".to_string(),
            structured_output: None,
            exit_code: None,
            error_message: None,
        }
    );
    let logged = exec
        .execute(&ClaimedRunnerJob {
            script: "console.log('checking', args.trigger); return { up: true };".to_string(),
            ..js_job.clone()
        })
        .await;
    assert_eq!(
        logged.output,
        format!(
            "checking {}\nReturn: {{\n  \"up\": true\n}}",
            bash_job
                .trigger
                .clone()
                .unwrap_or_else(|| "null".to_string())
        )
    );
    // A job sent without inputs hands the script no inputs and no trigger
    // (Node's getRunbookInputArgs).
    let without_inputs = exec
        .execute(&ClaimedRunnerJob {
            script: "return JSON.stringify(args);".to_string(),
            inputs: Value::Null,
            ..js_job.clone()
        })
        .await;
    assert_eq!(
        (without_inputs.success, without_inputs.output.as_str()),
        (true, "Return: {}")
    );
    let thrown = exec
        .execute(&ClaimedRunnerJob {
            script: "console.log('before'); throw new Error('no route');".to_string(),
            ..js_job.clone()
        })
        .await;
    assert_eq!(
        (
            thrown.success,
            thrown.output.as_str(),
            thrown.error_message.as_deref()
        ),
        (false, "before", Some("no route"))
    );

    let mut global_cfg = cfg.clone();
    global_cfg.is_global_runner = true;
    let mut global_exec = RunnerStepExecutor::new(global_cfg, "gk");
    // The step's own process runs the Runner's binary, which this test is not; the policy its
    // HTTP is held to is the one the step's options carry (oneuptime-runner's tests run it there).
    global_exec.js_evaluator = Arc::new(DefaultJsStepEvaluator::new(
        ou_runbook::runner_runtime::process_trust_roots(),
    ));
    // Global runner refuses Bash steps & metadata fetches in JS
    assert!(!global_exec.execute(&bash_job).await.success);
    let ssrf_js = ClaimedRunnerJob {
        script: "await axios.get('http://169.254.169.254/latest'); return 'reached';".to_string(),
        ..js_job.clone()
    };
    let ssrf_js_res = global_exec.execute(&ssrf_js).await;
    assert!(!ssrf_js_res.success, "{ssrf_js_res:?}");
    assert_eq!(ssrf_js_res.output, "");
    // Worded as Node's VMHttpBridge words it, its target labelled "Request URL".
    // An IP literal keeps its detail even where a refusal DNS decided would be
    // only "could not be reached.": it restates the URL and tells nothing more.
    assert_eq!(
        ssrf_js_res.error_message.as_deref(),
        Some(
            "Request URL points to a private, loopback, or link-local address and is not allowed."
        )
    );

    // 3. Kubectl strict argv execution with a fake kubectl script (never invokes shell!)
    let tmp = TempDir::new()?;
    let fake_kubectl = tmp.path().join("fake-kubectl");
    std::fs::write(&fake_kubectl, "#!/bin/sh\necho \"ARGV:$*\"\n")?;
    std::fs::set_permissions(&fake_kubectl, std::fs::Permissions::from_mode(0o755))?;
    exec.kubectl_binary = fake_kubectl.to_string_lossy().into_owned();

    let k_read = ClaimedRunnerJob {
        origin: RunnerJobOrigin::AiInvestigation,
        step_type: RunbookStepType::Kubectl,
        payload: json!({ "args": ["get", "pods", "-n", "payments"] }),
        credential: Some(json!({
            "apiServerUrl": "https://k8s.example",
            "token": format!("tok-{}", Uuid::new_v4().simple()),
        })),
        ..bash_job.clone()
    };
    let k_read_res = exec.execute(&k_read).await;
    assert!(k_read_res.success, "{k_read_res:?}");
    assert!(k_read_res.output.contains(" get pods -n payments"));

    // KubectlArgvGuard blocks `--kubeconfig` and `-o jsonpath-file=...` BEFORE spawning!
    let k_bad_flag = ClaimedRunnerJob {
        payload: json!({ "args": ["get", "pods", "-o", "jsonpath-file=/etc/passwd"] }),
        ..k_read.clone()
    };
    let k_bad_res = exec.execute(&k_bad_flag).await;
    assert!(!k_bad_res.success);
    assert!(k_bad_res
        .error_message
        .as_deref()
        .unwrap_or("")
        .contains("template file"));

    // 5. McpProxy: Node's framing (runner_mcp_proxy_tests), refused on the
    // Kubernetes agent's Runner before anything runs.
    let mcp_stdio_job = ClaimedRunnerJob {
        origin: RunnerJobOrigin::Runbook,
        step_type: RunbookStepType::McpProxy,
        payload: json!({
            "version": 1, "requestId": "r", "serverId": "s", "transportMode": "Stdio",
            "operation": "Ping", "timeoutMs": 5000, "maxResponseBytes": 4096,
            "stdio": {"command": "my-mcp-bin"},
        }),
        ..bash_job.clone()
    };
    let disabled = exec.execute(&mcp_stdio_job).await;
    assert_eq!(
        disabled.error_message.as_deref(),
        Some("Stdio MCP execution is disabled on this Runner. Set ONEUPTIME_RUNNER_MCP_STDIO_ALLOWLIST to allowlist approved executables.")
    );
    let mut k8s_cfg = cfg.clone();
    k8s_cfg.is_kubernetes_agent_mode = true;
    k8s_cfg.mcp_stdio_allowlist = vec!["my-mcp-bin".to_string()];
    let k8s_exec = RunnerStepExecutor::new(k8s_cfg, "kk");
    let k8s_refused = k8s_exec.execute(&mcp_stdio_job).await;
    assert!(
        k8s_refused
            .error_message
            .as_deref()
            .is_some_and(|message| message
                .starts_with("This Runner is the Kubernetes agent's in-cluster Runner")),
        "{k8s_refused:?}"
    );
    Ok(())
}

/// A JavaScript step's job, as a project's Runbook sends one.
fn javascript_job(script: &str) -> ClaimedRunnerJob {
    ClaimedRunnerJob {
        job_id: Uuid::new_v4(),
        runbook_execution_id: None,
        origin: RunnerJobOrigin::Runbook,
        step_id: "js1".to_string(),
        step_type: RunbookStepType::JavaScript,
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

/// Every expectation is what Node's Runner reported for the same script:
/// VMRunner with the Runner's `getJavaScriptSandboxPolicy`, read by
/// `getJavaScriptStepOutcome`. A refused private network address is
/// followed by what does reach one, on a project's own Runner and on a
/// global one, whose errors also keep what DNS answered to themselves.
#[tokio::test]
async fn a_javascript_step_is_refused_and_returns_as_on_nodes_runner(
) -> Result<(), Box<dyn std::error::Error>> {
    const OWN_HINT: &str = " A JavaScript step reaches public addresses only. Use a Bash step to call an address on this Runner's network.";
    const GLOBAL_HINT: &str = " Global Runners reach the internet only, and so do JavaScript steps on your own Runners. Use a Bash step on one of your own Runners to call an address on your network.";
    const PRIVATE: &str = "Request URL points to a private network address and is not allowed.";
    const LOCAL: &str =
        "Request URL points to a private, loopback, or link-local address and is not allowed.";
    let refusals = javascript_job(
        "for (const url of ['http://10.0.0.1/', 'http://127.0.0.1/', 'http://192.168.1.1:8080/x']) {
           try { await axios.get(url); console.log('sent'); } catch (e) { console.log(e.message); }
         }
         await axios.get('http://nowhere.invalid/');",
    );
    let failed = |hint: &str, error: &str| RunnerJobResult {
        success: false,
        output: format!("{PRIVATE}{hint}\n{LOCAL}\n{PRIVATE}{hint}"),
        structured_output: None,
        exit_code: None,
        error_message: Some(error.to_string()),
    };
    let returned = |output: &str| RunnerJobResult {
        success: true,
        output: output.to_string(),
        structured_output: None,
        exit_code: None,
        error_message: None,
    };

    let own_config = RunnerConfig::from_env(&EnvSource::new())?;
    let mut global_config = own_config.clone();
    global_config.is_global_runner = true;
    let own = RunnerStepExecutor::new(own_config, "own-runner-key");
    let mut global = RunnerStepExecutor::new(global_config, "global-runner-key");
    // As above: the step's own process is the Runner's binary, whose tests run it there.
    global.js_evaluator = Arc::new(DefaultJsStepEvaluator::new(
        ou_runbook::runner_runtime::process_trust_roots(),
    ));

    assert_eq!(
        own.execute(&refusals).await,
        failed(
            OWN_HINT,
            "Request URL hostname could not be resolved via DNS."
        )
    );
    assert_eq!(
        global.execute(&refusals).await,
        failed(GLOBAL_HINT, "Request URL could not be reached.")
    );

    for (runner, script, output) in [
        (&own, "return null;", "Return: null"),
        (&global, "return null;", "Return: null"),
        (&own, "return;", ""),
        (&own, "return undefined;", ""),
        (&own, "console.log('x');", "x"),
        (&own, "return 'text';", "Return: text"),
        (
            &own,
            "console.log('a'); return { a: 1, b: [2, 'c'] };",
            "a\nReturn: {\n  \"a\": 1,\n  \"b\": [\n    2,\n    \"c\"\n  ]\n}",
        ),
    ] {
        assert_eq!(
            runner.execute(&javascript_job(script)).await,
            returned(output),
            "{script}"
        );
    }
    Ok(())
}

/// A JavaScript step is bounded as Node's Runner bounds it: by its timeout
/// and 128 MiB, with no limit on how many statements it runs (#14098). The
/// interpreter's own bounds, 1,000,000 statements and 64 MiB, failed both
/// of these steps, which Node's Runner returned.
#[tokio::test]
async fn a_javascript_step_runs_and_holds_as_much_as_on_nodes_runner(
) -> Result<(), Box<dyn std::error::Error>> {
    let runner =
        RunnerStepExecutor::new(RunnerConfig::from_env(&EnvSource::new())?, "own-runner-key");
    for (script, output) in [
        (
            "let n = 0; for (let i = 0; i < 300000; i++) { n += i; } return n;",
            "Return: 44999850000",
        ),
        (
            "return 'x'.repeat(80 * 1024 * 1024).length;",
            "Return: 83886080",
        ),
    ] {
        assert_eq!(
            runner.execute(&javascript_job(script)).await,
            RunnerJobResult {
                success: true,
                output: output.to_string(),
                structured_output: None,
                exit_code: None,
                error_message: None,
            },
            "{script}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn live_runner_ingest_client_backoff_lease_renewal_and_metrics_server(
) -> Result<(), Box<dyn std::error::Error>> {
    // 1. Verify 6-attempt exponential backoff on flaky /job/:id/result endpoint (503 x2 -> 200)
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_c = attempts.clone();
    let flaky_app = Router::new().route(
        "/runner-ingest/job/{jobId}/result",
        post(move || {
            let c = attempts_c.clone();
            async move {
                let n = c.fetch_add(1, Ordering::SeqCst);
                if n < 2 {
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(json!({ "err": "busy" })),
                    )
                        .into_response()
                } else {
                    (StatusCode::OK, Json(json!({ "accepted": true }))).into_response()
                }
            }
        }),
    );
    let flaky_listener = TcpListener::bind("127.0.0.1:0").await?;
    let flaky_addr = flaky_listener.local_addr()?;
    let flaky_srv = tokio::spawn(async move {
        let _ = axum::serve(flaky_listener, flaky_app).await;
    });

    let runner_id = Uuid::new_v4();
    let flaky_client = RunnerIngestClient::new(
        &format!("http://{flaky_addr}"),
        runner_id,
        "runner-key-flaky",
    )?
    .with_result_backoff_ms(5, 20);
    let accepted = flaky_client
        .submit_job_result(
            Uuid::new_v4(),
            &RunnerJobResult {
                success: true,
                output: "ok".to_string(),
                structured_output: None,
                exit_code: Some(0),
                error_message: None,
            },
            Some(Utc::now() + ChronoDuration::seconds(10)),
        )
        .await?;
    assert!(accepted);
    assert_eq!(attempts.load(Ordering::SeqCst), 3);
    flaky_srv.abort();

    // 2. End-to-end live server (`build_router`) + `RunnerRuntime` claiming & completing a real Bash job!
    let (engine, _) = RunbookExecutionEngine::in_memory();
    let engine = Arc::new(engine);
    let project_id = Uuid::new_v4();
    let rb_id = Uuid::new_v4();
    let live_runner_id = Uuid::new_v4();
    let live_runner_key = "live-runner-secret-key-999";

    let mut step = RunbookStep {
        id: "s1".to_string(),
        name: "echo".to_string(),
        step_type: RunbookStepType::Bash.into(),
        script: "echo hello-live-$ONEUPTIME_INPUT_TARGET".to_string(),
        payload: json!({}),
        runner_id: Some(live_runner_id),
        claim_timeout_ms: Some(30_000),
        timeout_in_ms: 10_000,
        continue_on_error: false,
        order: None,
        require_approval_before_running: false,
        require_approval: false,
    };
    step.runner_id = Some(live_runner_id);
    engine.upsert_runbook(Runbook {
        id: rb_id,
        project_id,
        name: "Live Runner Test".to_string(),
        is_enabled: true,
        is_webhook_enabled: false,
        webhook_secret_key: None,
        steps: vec![step],
        next_scheduled_run_at: None,
        schedule_interval_secs: None,
    });

    let server_state = Arc::new(RunbookServerState::new(engine.clone()));
    server_state.upsert_runner(RegisteredRunner {
        id: live_runner_id,
        project_id: Some(project_id),
        key: live_runner_key.to_string(),
        is_global_runner: false,
        is_kubernetes_agent: false,
        cluster_identifier: None,
        capabilities: RunnerCapabilitySet {
            can_run_runbooks: true,
            can_run_code_fix_tasks: false,
            can_run_ai_commands: false,
        },
        version: None,
        host_info: json!({}),
        takes_code_fixes: None,
        connection_status: RunnerConnectionStatus::Disconnected,
        last_alive: None,
    });

    let server_listener = TcpListener::bind("127.0.0.1:0").await?;
    let server_addr = server_listener.local_addr()?;
    let server_app = build_router(server_state.clone());
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(server_listener, server_app).await;
    });

    // Start and park execution
    let exec = engine
        .start_execution(
            StartRunbookRequest {
                runbook_id: rb_id,
                project_id,
                trigger_type: RunbookTriggerType::Manual,
                trigger_details: None,
                inputs_body: Some(json!({ "target": "world" })),
                raw_body_len: None,
                incident_id: None,
                alert_id: None,
                scheduled_maintenance_id: None,
                triggered_by_user_id: None,
            },
            Utc::now(),
        )
        .await?;
    let parked = engine.run_execution(exec.id, Utc::now()).await?;
    assert_eq!(parked.status, RunbookExecutionStatus::WaitingOnRunner);
    let job_id = parked.step_executions[0].runner_job_id.ok_or("job_id")?;

    // Start RunnerRuntime against the live Axum server
    let mut env = EnvSource::new();
    env.set("ONEUPTIME_URL", format!("http://{server_addr}"));
    env.set("ONEUPTIME_RUNNER_ID", live_runner_id.to_string());
    env.set("ONEUPTIME_RUNNER_KEY", live_runner_key);
    env.set("ONEUPTIME_RUNNER_POLL_INTERVAL_MS", "100");
    env.set("ONEUPTIME_RUNNER_HEARTBEAT_INTERVAL_MS", "1000");
    env.set("ONEUPTIME_RUNNER_JOB_HEARTBEAT_INTERVAL_MS", "500");
    env.set("PORT", port_of_its_own()?.to_string());

    let cfg = RunnerConfig::from_env(&env)?;
    let runtime = RunnerRuntime::from_config(cfg.clone())?;
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let rt_task = tokio::spawn(async move { runtime.run_until(shutdown_rx).await });

    // Wait up to 3s for RunnerRuntime to heartbeat, claim, execute Bash, and submit result!
    let mut completed = false;
    for _ in 0..30 {
        if let Some(j) = engine.get_job(job_id) {
            if j.status.is_terminal() {
                completed = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(completed, "RunnerRuntime should claim and finish job");
    let finished = engine.run_execution(exec.id, Utc::now()).await?;
    assert_eq!(finished.status, RunbookExecutionStatus::Completed);
    assert!(finished.step_executions[0]
        .output
        .as_deref()
        .unwrap_or("")
        .contains("hello-live-world"));

    // Graceful shutdown triggers `/runner-ingest/disconnect`
    let _ = shutdown_tx.send(true);
    tokio::time::timeout(Duration::from_secs(20), rt_task)
        .await
        .map_err(|_| "the Runner did not stop")???;
    assert_eq!(
        server_state
            .get_runner(live_runner_id)
            .map(|r| r.connection_status),
        Some(RunnerConnectionStatus::Disconnected)
    );

    // 3. Pre-spawn heartbeat abort when execution is cancelled before spawn!
    let cancel_exec = engine
        .start_execution(
            StartRunbookRequest {
                runbook_id: rb_id,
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
            Utc::now(),
        )
        .await?;
    let _ = engine.run_execution(cancel_exec.id, Utc::now()).await?;
    let client = RunnerIngestClient::new(
        &format!("http://{server_addr}"),
        live_runner_id,
        live_runner_key,
    )?;
    let claimed = client
        .claim_next_job(&[RunnerJobOrigin::Runbook], &[RunbookStepType::Bash])
        .await?
        .ok_or("claimed")?;
    // Cancel execution right after claim so pre-spawn heartbeat gets 404 (cancelled) -> LeaseLost!
    engine
        .cancel_execution(
            cancel_exec.id,
            project_id,
            &InteractionProps::root(),
            Utc::now(),
        )
        .await?;
    assert_eq!(
        client
            .heartbeat_job(claimed.job_id, Duration::from_secs(2))
            .await?,
        JobHeartbeatOutcome::LeaseLost
    );
    let step_exec = RunnerStepExecutor::new(cfg, live_runner_key);
    let accepted_cancelled =
        run_claimed_job_lifecycle(&client, &step_exec, claimed, Duration::from_millis(200)).await?;
    assert!(!accepted_cancelled);

    // 4. Test `/metrics`, `/metrics/queue-size`, `/health` router
    let metrics_state = Arc::new(RunnerMetricsState::new(
        RunnerCapabilitySet {
            can_run_runbooks: true,
            can_run_code_fix_tasks: false,
            can_run_ai_commands: false,
        },
        None,
    ));
    let m_app = build_metrics_router(metrics_state.clone());
    let qs_resp = m_app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/metrics/queue-size")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(qs_resp.status(), StatusCode::OK);
    let qs_json: Value = serde_json::from_slice(&qs_resp.into_body().collect().await?.to_bytes())?;
    assert_eq!(qs_json["queueSize"], 0);

    let prom_resp = m_app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/metrics")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(prom_resp.status(), StatusCode::OK);
    let prom_text = String::from_utf8(prom_resp.into_body().collect().await?.to_bytes().to_vec())?;
    assert!(prom_text.contains("oneuptime_runner_active_jobs"));

    let health_resp = m_app
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/health")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(health_resp.status(), StatusCode::OK);

    server_task.abort();
    Ok(())
}

#[tokio::test]
async fn runner_runtime_edge_paths_mid_run_stop_http_mcp_and_metrics_cache(
) -> Result<(), Box<dyn std::error::Error>> {
    // Step executor edge paths: Bash fail + timeout, JS empty
    let mcp_app = Router::new()
        .route(
            "/api/ai-agent-task/get-pending-task-count",
            post(|| async { (StatusCode::OK, Json(json!({"count": "12"}))) }),
        )
        .route(
            "/runner-ingest/job/{jobId}/heartbeat",
            post(|| async {
                (
                    StatusCode::OK,
                    Json(json!({"status": "ok", "stop": true, "reason": "kill-switch"})),
                )
            }),
        )
        .route(
            "/runner-ingest/job/{jobId}/result",
            post(|| async { (StatusCode::BAD_REQUEST, Json(json!({"message": "bad"}))) }),
        )
        .route(
            "/runner-ingest/heartbeat",
            post(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
        )
        .route(
            "/runner-ingest/claim-next-job",
            post(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
        )
        .route(
            "/runner-ingest/disconnect",
            post(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
        );
    let mcp_listener = TcpListener::bind("127.0.0.1:0").await?;
    let mcp_port = mcp_listener.local_addr()?.port();
    let mcp_srv = tokio::spawn(async move {
        let _ = axum::serve(mcp_listener, mcp_app).await;
    });

    let cfg = RunnerConfig::from_env(&EnvSource::new())?;
    let exec = RunnerStepExecutor::new(cfg.clone(), "rk-edge");

    let base_job = ClaimedRunnerJob {
        job_id: Uuid::new_v4(),
        runbook_execution_id: None,
        origin: RunnerJobOrigin::Runbook,
        step_id: "s1".to_string(),
        step_type: RunbookStepType::Bash,
        script: "echo err >&2; exit 3".to_string(),
        payload: json!({}),
        credential: None,
        inputs: json!({}),
        trigger: None,
        // Ends long before this, however loaded the machine is.
        timeout_in_ms: 30_000,
        lease_expires_at: None,
        secret_values: Vec::new(),
    };
    let bash_fail = exec.execute(&base_job).await;
    assert!(!bash_fail.success);
    assert_eq!(bash_fail.exit_code, Some(3));

    // A blank JavaScript step runs, as in Node, and has nothing to say.
    assert_eq!(
        exec.execute(&ClaimedRunnerJob {
            step_type: RunbookStepType::JavaScript,
            script: "   ".to_string(),
            ..base_job.clone()
        })
        .await,
        RunnerJobResult {
            success: true,
            output: String::new(),
            structured_output: None,
            exit_code: None,
            error_message: None,
        }
    );

    // Unsupported step type on Runner (Manual)
    assert!(
        !exec
            .execute(&ClaimedRunnerJob {
                step_type: RunbookStepType::Manual,
                ..base_job.clone()
            })
            .await
            .success
    );

    // 3. RunnerIngestClient error paths & pre-spawn Stop handling
    let err_client = RunnerIngestClient::new(
        &format!("http://127.0.0.1:{mcp_port}"),
        Uuid::new_v4(),
        "rk-err",
    )?
    .with_result_backoff_ms(1, 5);
    assert_eq!(err_client.runner_key(), "rk-err");
    assert!(err_client
        .heartbeat("1", json!({}), false, None)
        .await
        .is_err());
    assert!(err_client
        .claim_next_job(&[RunnerJobOrigin::Runbook], &[RunbookStepType::Bash])
        .await
        .is_err());
    assert!(err_client.disconnect().await.is_err());
    assert_eq!(
        err_client
            .heartbeat_job(Uuid::new_v4(), Duration::from_secs(2))
            .await?,
        JobHeartbeatOutcome::Stop("kill-switch".to_string())
    );
    // Pre-spawn Stop submits failure result, which a 400 refuses: not taken, as in Node
    assert!(
        !run_claimed_job_lifecycle(&err_client, &exec, base_job.clone(), Duration::from_secs(5))
            .await?
    );

    // 4. A mid-run lease-renewal Stop lets the step finish and reports it, as in Node.
    let hb_calls = Arc::new(AtomicUsize::new(0));
    let hb_calls_c = hb_calls.clone();
    let mid_stop_app = Router::new()
        .route(
            "/runner-ingest/job/{jobId}/heartbeat",
            post(move || {
                let c = hb_calls_c.clone();
                async move {
                    if c.fetch_add(1, Ordering::SeqCst) == 0 {
                        (StatusCode::OK, Json(json!({ "status": "ok" })))
                    } else {
                        (
                            StatusCode::OK,
                            Json(json!({ "status": "ok", "stop": true, "reason": "cancelled mid-run" })),
                        )
                    }
                }
            }),
        )
        .route(
            "/runner-ingest/job/{jobId}/result",
            post(|| async { (StatusCode::OK, Json(json!({ "accepted": true }))) }),
        );
    let mid_listener = TcpListener::bind("127.0.0.1:0").await?;
    let mid_addr = mid_listener.local_addr()?;
    let mid_srv = tokio::spawn(async move {
        let _ = axum::serve(mid_listener, mid_stop_app).await;
    });
    let mid_client =
        RunnerIngestClient::new(&format!("http://{mid_addr}"), Uuid::new_v4(), "rk-mid")?;
    let slow_job = ClaimedRunnerJob {
        script: "sleep 0.3".to_string(),
        timeout_in_ms: 15_000,
        ..base_job.clone()
    };
    let aborted =
        run_claimed_job_lifecycle(&mid_client, &exec, slow_job, Duration::from_millis(50)).await?;
    assert!(aborted);
    mid_srv.abort();

    // 5. RunnerMetricsState::get_queue_size with enabled code fixes + 10s cache hit!
    let cf_client = CodeFixBackendClient::new(&format!("http://127.0.0.1:{mcp_port}"), "a1", "k1")?;
    let ms = RunnerMetricsState::new(
        RunnerCapabilitySet {
            can_run_runbooks: true,
            can_run_code_fix_tasks: true,
            can_run_ai_commands: false,
        },
        Some(cf_client),
    );
    assert_eq!(ms.get_queue_size().await?, 12);
    // Second call returns cached value immediately
    assert_eq!(ms.get_queue_size().await?, 12);

    mcp_srv.abort();
    Ok(())
}

/// A POST route that counts its calls and answers `reply`.
fn counting_route(counter: &Arc<AtomicUsize>, reply: Value) -> axum::routing::MethodRouter {
    let counter = Arc::clone(counter);
    post(move || {
        counter.fetch_add(1, Ordering::SeqCst);
        let reply = reply.clone();
        async move { Json(reply) }
    })
}

/// A runner told to stop while a heartbeat is under way claims no job after it, though a poll
/// fell due meanwhile: the stop wins over the poll interval's tick.
#[tokio::test]
async fn a_runner_stopped_during_a_heartbeat_claims_nothing_after_the_stop(
) -> Result<(), Box<dyn std::error::Error>> {
    let claims = Arc::new(AtomicUsize::new(0));
    let disconnects = Arc::new(AtomicUsize::new(0));
    // Each heartbeat says it has started, then takes long enough for polls to fall due.
    let (heartbeat_started, mut heartbeats) = tokio::sync::mpsc::unbounded_channel::<()>();
    let capabilities = json!({ "capabilities": {
        "canRunRunbooks": true,
        "canRunCodeFixTasks": false,
        "canRunAiCommands": false,
    } });
    let slow_heartbeat = post(move || {
        let _ = heartbeat_started.send(());
        let reply = capabilities.clone();
        async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            Json(reply)
        }
    });
    let app = Router::new()
        .route("/runner-ingest/heartbeat", slow_heartbeat)
        .route(
            "/runner-ingest/claim-next-job",
            counting_route(&claims, json!({ "job": null })),
        )
        .route(
            "/runner-ingest/disconnect",
            counting_route(&disconnects, json!({})),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let mut env = EnvSource::new();
    env.set("ONEUPTIME_URL", format!("http://{addr}"));
    env.set("ONEUPTIME_RUNNER_ID", Uuid::new_v4().to_string());
    env.set("ONEUPTIME_RUNNER_KEY", "stopped-runner-key");
    env.set("ONEUPTIME_RUNNER_POLL_INTERVAL_MS", "10");
    env.set("PORT", port_of_its_own()?.to_string());
    let cfg = RunnerConfig::from_env(&env)?;
    // Unbiased, the stop lost to the due poll once in two runs.
    const RUNS: usize = 20;
    for _ in 0..RUNS {
        let runtime = RunnerRuntime::from_config(cfg.clone())?;
        let (stop, stopped) = watch::channel(false);
        let run = tokio::spawn(runtime.run_until(stopped));
        tokio::time::timeout(Duration::from_secs(10), heartbeats.recv())
            .await?
            .ok_or("the heartbeat route is gone")?;
        // The loop waits on the heartbeat, so nothing is claimed until it has answered.
        let claimed_before_the_stop = claims.load(Ordering::SeqCst);
        stop.send(true)?;
        tokio::time::timeout(Duration::from_secs(10), run).await???;
        assert_eq!(claims.load(Ordering::SeqCst), claimed_before_the_stop);
    }
    server.abort();
    assert_eq!(disconnects.load(Ordering::SeqCst), RUNS);
    Ok(())
}

/// A global Runner whose heartbeat is answered with a raise logs at it until the
/// raise's time is up, then at `LOG_LEVEL` again by itself, without another
/// heartbeat (Node's Heartbeat job and `applyRaisedLogLevel`, #12835).
#[tokio::test]
async fn a_runner_logs_at_the_level_its_heartbeat_is_answered_with_until_it_ends(
) -> Result<(), Box<dyn std::error::Error>> {
    let now = Utc::now();
    let raise = RaisedLogLevel {
        service: "runner".to_string(),
        level: "DEBUG".to_string(),
        raised_at: (now - ChronoDuration::seconds(1)).to_rfc3339(),
        until: (now + ChronoDuration::milliseconds(1_500)).to_rfc3339(),
        raised_by_user_id: None,
    };
    let answer = json!({
        "status": "ok",
        "isGlobalRunner": true,
        "globalStepTypes": ["JavaScript"],
        "capabilities": { "canRunRunbooks": true, "canRunCodeFixTasks": false, "canRunAiCommands": false },
        "raisedLogLevel": raise.answer(),
    });
    let app = Router::new()
        .route(
            "/runner-ingest/heartbeat",
            post(move || {
                let answer = answer.clone();
                async move { Json(answer) }
            }),
        )
        .route(
            "/runner-ingest/claim-next-job",
            post(|| async { Json(json!({ "job": null })) }),
        )
        .route(
            "/runner-ingest/disconnect",
            post(|| async { Json(json!({})) }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let mut env = EnvSource::new();
    env.set("ONEUPTIME_URL", format!("http://{addr}"));
    env.set("ONEUPTIME_RUNNER_ID", Uuid::new_v4().to_string());
    env.set("ONEUPTIME_RUNNER_KEY", "raised-runner-key");
    env.set("PORT", port_of_its_own()?.to_string());
    let (logs, _filter) = LogLevelSwitch::new("info");
    let runtime =
        RunnerRuntime::from_config(RunnerConfig::from_env(&env)?)?.with_raised_logs(logs.clone());
    let (stop, stopped) = watch::channel(false);
    let run = tokio::spawn(runtime.run_until(stopped));

    let raised = tokio::time::timeout(Duration::from_secs(10), async {
        while logs.current_level() != LevelFilter::DEBUG {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(
        raised.is_ok(),
        "the Runner never logged at the raised level"
    );
    assert_eq!(
        logs.applied().map(|held| held.service),
        Some("runner".to_string())
    );
    // The next heartbeat comes a minute later: the raise ends by itself before.
    let ended = tokio::time::timeout(Duration::from_secs(10), async {
        while logs.current_level() != LevelFilter::INFO {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(ended.is_ok(), "the raise never ended");

    stop.send(true)?;
    tokio::time::timeout(Duration::from_secs(10), run).await???;
    server.abort();
    Ok(())
}

/// What a step returns is written into its output and dropped on the Runner's own threads, whose
/// stack is far smaller than the one the step's script runs on.
#[test]
fn a_value_nested_as_deep_as_a_step_can_make_one_is_written_into_its_output(
) -> Result<(), Box<dyn std::error::Error>> {
    for around in ["[value]", "{ value }"] {
        let script = format!(
            "let value = 1; for (let level = 0; level < 990; level++) {{ value = {around}; }} \
             return value;"
        );
        let result = block_on_a_server_thread(move || async move {
            DefaultJsStepEvaluator::new(TrustRoots::web_pki())
                .evaluate(&script, &json!({}), false, Duration::from_secs(30))
                .await
        })?;
        assert_eq!(result.error_message, None, "{around}");
        assert!(result.output.starts_with("Return: "), "{around}");
    }
    Ok(())
}

/// The layout of what a step returns can take a thousand times the memory of the value, which is
/// all that the step's own limit counts: 40 MB of these 20,000 numbers inside 990 lists, of which
/// the output keeps 50 KB.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_value_is_laid_out_no_further_than_the_output_keeps(
) -> Result<(), Box<dyn std::error::Error>> {
    let evaluator = DefaultJsStepEvaluator::new(TrustRoots::web_pki());
    let returned = |returns: &'static str| {
        let evaluator = evaluator.clone();
        async move {
            let script = format!(
                "let value = Array(20000).fill(0); \
                 for (let level = 0; level < 990; level++) {{ value = [value]; }} \
                 return {returns};"
            );
            evaluator
                .evaluate(&script, &json!({}), false, Duration::from_secs(30))
                .await
        }
    };
    // What the engine itself takes, and the same value without its layout.
    assert_eq!(returned("value.length").await.output, "Return: 1");
    ou_testkit::forget_most_memory()?;
    let before = ou_testkit::most_memory_kb()?;
    let result = returned("value").await;
    let took = ou_testkit::most_memory_kb()? - before;
    assert_eq!(result.error_message, None);
    let laid_out: String = (0..990)
        .map(|level| format!("{}[\n", "  ".repeat(level)))
        .collect();
    let whole = format!("Return: {laid_out}");
    assert_eq!(result.output, truncate_bytes(&whole, MAX_BASH_OUTPUT_BYTES));
    assert!(took < 40_000, "the step took {took} kB");
    Ok(())
}
