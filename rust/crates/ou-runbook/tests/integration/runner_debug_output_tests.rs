//! What the Runner holds secret never shows in a `{:?}`: a log line or an
//! error that prints one of its values must not print its key, a step's
//! credential or the secrets a step was handed.

use chrono::Utc;
use ou_config::EnvSource;
use ou_runbook::{
    ClaimedRunnerJob, CodeFixBackendClient, ExternalMcpServerConfig, PreparedJobVariables,
    RegisteredKubernetesAiAgent, RegisteredResourceAiAgent, RegisteredRunner, ResolvedJobSecrets,
    ResolvedRunbookVariable, Runbook, RunbookExecutionEngine, RunbookServerState, RunbookStepType,
    RunbookVariableRecord, RunbookVariableReference, RunbookVariableResolution,
    RunbookVariableScope, RunnerCapabilitySet, RunnerConfig, RunnerConnectionStatus,
    RunnerIngestClient, RunnerJob, RunnerJobOrigin, RunnerJobStatus, RunnerStepExecutor,
    SecretRedactor, TelemetryIngestKeyRecord,
};
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn what_the_runner_holds_secret_is_never_printed() -> TestResult {
    // Made at run time: neither is a credential anywhere.
    let runner_key = format!("runner-key-{}", Uuid::new_v4());
    let secret = format!("step-secret-{}", Uuid::new_v4());

    let mut env = EnvSource::new();
    env.set("ONEUPTIME_RUNNER_ID", Uuid::new_v4().to_string());
    env.set("ONEUPTIME_RUNNER_KEY", runner_key.clone());
    let config = RunnerConfig::from_env(&env)?;
    let job_id = Uuid::new_v4();
    let job: ClaimedRunnerJob = serde_json::from_value(json!({
        "jobId": job_id,
        "stepId": "restart-web",
        "stepType": "Bash",
        "script": format!("echo {secret}"),
        "payload": { "token": secret },
        "credential": { "password": secret },
        "inputs": { "password": secret },
        "secretValues": [secret],
    }))?;
    let mut executor = RunnerStepExecutor::new(config.clone(), runner_key.clone());
    executor.base_env_override = Some(BTreeMap::from([(
        "ONEUPTIME_RUNNER_KEY".to_string(),
        runner_key.clone(),
    )]));
    let ingest = RunnerIngestClient::new("http://127.0.0.1:9", job_id, runner_key.clone())?;
    let backend = CodeFixBackendClient::new("http://127.0.0.1:9", "runner", runner_key.clone())?;
    let redactor = SecretRedactor::new();
    redactor.set_runner_key(Some(runner_key.clone()));
    redactor.register(&secret, "PASSWORD");

    let printed = [
        format!("{config:?}"),
        format!("{job:?}"),
        format!("{executor:?}"),
        format!("{ingest:?}"),
        format!("{backend:?}"),
        format!("{redactor:?}"),
    ];
    for shown in &printed {
        assert!(!shown.contains(&runner_key), "the Runner's key: {shown}");
        assert!(!shown.contains(&secret), "a step's secret: {shown}");
    }
    // What names each is still there.
    assert!(printed[1].contains(&job_id.to_string()) && printed[1].contains("restart-web"));
    assert!(printed[0].contains("oneuptime_url") && printed[2].contains("kubectl_binary"));
    assert!(printed[3].contains("127.0.0.1:9") && printed[4].contains("127.0.0.1:9"));
    assert!(printed[5].contains("registered: 1"));
    Ok(())
}

#[test]
fn what_the_runbook_server_holds_secret_is_never_printed() -> TestResult {
    let project_id = Uuid::new_v4();
    let runner_id = Uuid::new_v4();
    let k8s_agent_id = Uuid::new_v4();
    let res_agent_id = Uuid::new_v4();
    let mcp_id = Uuid::new_v4();
    let runbook_id = Uuid::new_v4();
    let job_id = Uuid::new_v4();

    let runner_key = format!("srv-runner-key-{}", Uuid::new_v4());
    let k8s_key = format!("srv-k8s-key-{}", Uuid::new_v4());
    let resource_key = format!("srv-resource-key-{}", Uuid::new_v4());
    let mcp_header_secret = format!("srv-mcp-bearer-{}", Uuid::new_v4());
    let ingest_key = format!("srv-ingest-key-{}", Uuid::new_v4());
    let webhook_secret = format!("srv-webhook-secret-{}", Uuid::new_v4());
    let resolved_secret = format!("srv-resolved-secret-{}", Uuid::new_v4());
    let project_secret = format!("srv-project-secret-{}", Uuid::new_v4());

    let runner = RegisteredRunner {
        id: runner_id,
        project_id: Some(project_id),
        key: runner_key.clone(),
        is_global_runner: false,
        is_kubernetes_agent: false,
        cluster_identifier: None,
        capabilities: RunnerCapabilitySet::default(),
        version: Some("18.8.0".to_string()),
        host_info: json!({ "hostname": "runner-01" }),
        takes_code_fixes: true,
        connection_status: RunnerConnectionStatus::Connected,
        last_alive: Some(Utc::now()),
        diagnostic_log_lines: Vec::new(),
    };

    let k8s_agent = RegisteredKubernetesAiAgent {
        id: k8s_agent_id,
        project_id,
        cluster_identifier: "prod-us-east".to_string(),
        key: ou_runbook::sha256_hex(&k8s_key),
        connection_status: RunnerConnectionStatus::Connected,
        last_alive: Some(Utc::now()),
        version: Some("18.8.0".to_string()),
    };

    let resource_agent = RegisteredResourceAiAgent {
        id: res_agent_id,
        project_id,
        resource_type: "Docker".to_string(),
        resource_identifier: "docker-01".to_string(),
        resource_name: "Docker 01".to_string(),
        key: ou_runbook::sha256_hex(&resource_key),
        connection_status: RunnerConnectionStatus::Connected,
        last_alive: Some(Utc::now()),
        version: Some("18.8.0".to_string()),
    };

    let mut mcp_headers = HashMap::new();
    mcp_headers.insert(
        "Authorization".to_string(),
        format!("Bearer {mcp_header_secret}"),
    );
    let mcp_cfg = ExternalMcpServerConfig {
        id: mcp_id,
        project_id,
        endpoint: "https://mcp.internal.example/mcp".to_string(),
        transport: "http".to_string(),
        headers: mcp_headers,
        oauth: Some(json!({
            "tokenUrl": "https://auth.internal.example/token",
            "clientId": "client",
            "clientSecret": mcp_header_secret.clone(),
        })),
        secret_values: vec![mcp_header_secret.clone()],
        is_enabled: true,
    };

    let ingest_record = TelemetryIngestKeyRecord {
        key: ingest_key.clone(),
        project_id,
    };

    let runbook = Runbook {
        id: runbook_id,
        project_id,
        name: "Restart API".to_string(),
        is_enabled: true,
        is_webhook_enabled: true,
        webhook_secret_key: Some(webhook_secret.clone()),
        steps: Vec::new(),
        next_scheduled_run_at: None,
        schedule_interval_secs: None,
    };

    let runner_job = RunnerJob {
        job_id,
        project_id,
        runbook_execution_id: None,
        runner_id: Some(runner_id),
        kubernetes_ai_agent_id: None,
        resource_ai_agent_id: None,
        cluster_identifier: None,
        resource_identifier: None,
        origin: RunnerJobOrigin::Runbook,
        step_id: "step-1".to_string(),
        step_type: RunbookStepType::Bash,
        status: RunnerJobStatus::Claimed,
        script: "echo {{global.variables.DB_TOKEN}}".to_string(),
        payload: json!({}),
        secret_variable_names: vec!["DB_TOKEN".to_string()],
        external_mcp_server_id: None,
        inputs: json!({}),
        trigger: Some("Manual".to_string()),
        timeout_in_ms: 30_000,
        created_at: Utc::now(),
        claimed_at: Some(Utc::now()),
        lease_expires_at: None,
        resolved_secret_values: vec![resolved_secret.clone()],
        result: None,
    };

    let resolved = ResolvedJobSecrets {
        script: format!("echo {resolved_secret}"),
        payload: json!({ "password": resolved_secret }),
        secret_values: vec![resolved_secret.clone()],
    };

    let variable_secret = format!("var-secret-{}", Uuid::new_v4());
    let variable_record = RunbookVariableRecord {
        id: Uuid::new_v4(),
        project_id,
        runbook_id: Some(runbook_id),
        name: "SSH_KEY".to_string(),
        value: None,
        secret_value: Some(variable_secret.clone()),
        is_secret: true,
        is_available_to_global_runners: false,
        allow_all_project_runners: false,
        runner_ids: vec![runner_id],
    };
    let resolved_var = ResolvedRunbookVariable {
        reference: RunbookVariableReference {
            scope: RunbookVariableScope::Local,
            name: "SSH_KEY".to_string(),
        },
        is_secret: true,
        value: variable_secret.clone(),
    };
    let mut resolution = RunbookVariableResolution::default();
    resolution
        .variables
        .insert(resolved_var.reference.key(), resolved_var.clone());
    resolution.secret_values.push(variable_secret.clone());
    let prepared = PreparedJobVariables::Ready {
        script: format!("echo {variable_secret}"),
        payload: json!({ "script": format!("echo {variable_secret}") }),
        credential: Some(json!({ "privateKey": variable_secret })),
        secret_values: vec![variable_secret.clone()],
    };

    let (engine, _queue) = RunbookExecutionEngine::in_memory();
    let engine = Arc::new(engine);
    engine.upsert_runbook(runbook.clone());
    engine.set_project_secret(project_id, "DB_PASSWORD", project_secret.clone());
    engine.upsert_runbook_variable(variable_record.clone());
    engine.upsert_job(runner_job.clone(), Some(runner_id));

    let server_state = RunbookServerState::new(Arc::clone(&engine));
    server_state.upsert_runner(runner.clone());
    server_state.upsert_kubernetes_ai_agent(k8s_agent.clone());
    server_state.upsert_resource_ai_agent(resource_agent.clone());
    server_state.upsert_external_mcp_server(mcp_cfg.clone());
    server_state.add_telemetry_ingest_key(ingest_record.key.clone(), ingest_record.project_id);

    let secrets = [
        runner_key.as_str(),
        k8s_key.as_str(),
        resource_key.as_str(),
        mcp_header_secret.as_str(),
        ingest_key.as_str(),
        webhook_secret.as_str(),
        resolved_secret.as_str(),
        project_secret.as_str(),
        variable_secret.as_str(),
    ];

    let outputs = [
        (
            "RegisteredRunner",
            format!("{runner:?}"),
            format!("{runner:#?}"),
        ),
        (
            "RegisteredKubernetesAiAgent",
            format!("{k8s_agent:?}"),
            format!("{k8s_agent:#?}"),
        ),
        (
            "RegisteredResourceAiAgent",
            format!("{resource_agent:?}"),
            format!("{resource_agent:#?}"),
        ),
        (
            "ExternalMcpServerConfig",
            format!("{mcp_cfg:?}"),
            format!("{mcp_cfg:#?}"),
        ),
        (
            "TelemetryIngestKeyRecord",
            format!("{ingest_record:?}"),
            format!("{ingest_record:#?}"),
        ),
        ("Runbook", format!("{runbook:?}"), format!("{runbook:#?}")),
        (
            "RunnerJob",
            format!("{runner_job:?}"),
            format!("{runner_job:#?}"),
        ),
        (
            "ResolvedJobSecrets",
            format!("{resolved:?}"),
            format!("{resolved:#?}"),
        ),
        (
            "RunbookExecutionEngine",
            format!("{engine:?}"),
            format!("{engine:#?}"),
        ),
        (
            "RunbookServerState",
            format!("{server_state:?}"),
            format!("{server_state:#?}"),
        ),
        (
            "RunbookVariableRecord",
            format!("{variable_record:?}"),
            format!("{variable_record:#?}"),
        ),
        (
            "ResolvedRunbookVariable",
            format!("{resolved_var:?}"),
            format!("{resolved_var:#?}"),
        ),
        (
            "RunbookVariableResolution",
            format!("{resolution:?}"),
            format!("{resolution:#?}"),
        ),
        (
            "PreparedJobVariables",
            format!("{prepared:?}"),
            format!("{prepared:#?}"),
        ),
    ];

    for (label, compact, pretty) in &outputs {
        for secret in &secrets {
            assert!(
                !compact.contains(secret),
                "{label} compact Debug leaked secret: {compact}"
            );
            assert!(
                !pretty.contains(secret),
                "{label} pretty Debug leaked secret: {pretty}"
            );
        }
    }

    // Identifying metadata and presence/count flags stay visible for diagnostics.
    assert!(
        outputs[0].1.contains(&runner_id.to_string()) && outputs[0].1.contains("key_set: true")
    );
    assert!(outputs[1].1.contains("prod-us-east") && outputs[1].1.contains("key_set: true"));
    assert!(outputs[2].1.contains("docker-01") && outputs[2].1.contains("key_set: true"));
    assert!(outputs[3].1.contains("Authorization") && outputs[3].1.contains("header_count: 1"));
    assert!(
        outputs[4].1.contains(&project_id.to_string()) && outputs[4].1.contains("key_set: true")
    );
    assert!(
        outputs[5].1.contains("Restart API")
            && outputs[5].1.contains("webhook_secret_key_set: true")
    );
    assert!(
        outputs[6].1.contains(&job_id.to_string())
            && outputs[6].1.contains("resolved_secret_count: 1")
    );
    assert!(outputs[7].1.contains("secret_count: 1"));
    assert!(outputs[8].1.contains("project_secret_count: 1"));
    Ok(())
}
