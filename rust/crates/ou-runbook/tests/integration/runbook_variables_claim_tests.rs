//! Unit and live-PostgreSQL integration tests for `#14102`:
//! Runbook variable store (`RunbookVariable` / `RunbookVariableRunner`),
//! claim-time variable resolution & refusals, SSH / kubeconfig credential
//! construction, encryption/decryption rotation, and output double-redaction.

use super::private_record_runs_pg_tests::row;
use axum::{
    body::Body,
    http::{Method, Request, StatusCode},
    Router,
};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::Utc;
use http_body_util::BodyExt as _;
use ou_crypto::encrypt;
use ou_jobs::PgJobQueue;
use ou_runbook::{
    build_router, describe_runbook_variable_problems, find_runbook_variable_references,
    get_pinned_ssh_host_keys, get_ssh_host_key_problem, is_ssh_private_key,
    parse_single_runbook_variable_reference, prepare_job_variables,
    replace_runbook_variable_references, ssh_host_key_fingerprint, DefaultWorkerStepExecutor,
    HttpStepExecutionContext, PgRunbookServerState, PgRunbookStore, PreparedJobVariables,
    RegisteredRunner, Runbook, RunbookExecutionEngine, RunbookServerState, RunbookStep,
    RunbookStepType, RunbookTriggerType, RunbookVariableAccess, RunbookVariableProblem,
    RunbookVariableProblemReason, RunbookVariableRecord, RunbookVariableReference,
    RunbookVariableScope, RunnerCapabilitySet, RunnerConnectionStatus, RunnerJob, RunnerJobOrigin,
    RunnerJobStatus, ServerSecurityConfig, StartRunbookRequest, WorkerStepExecutor,
    KUBECONFIG_CREDENTIAL_TYPE, REMOVED_CREDENTIAL_COMMAND_REFUSAL, SSH_CREDENTIAL_TYPE,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn post_json(
    router: &Router,
    uri: &str,
    headers: &[(&str, &str)],
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut req = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("content-type", "application/json");
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let resp = router
        .clone()
        .oneshot(req.body(Body::from(body.to_string()))?)
        .await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, parsed))
}

fn make_ed25519_public_key_line() -> (String, String) {
    let key_type = b"ssh-ed25519";
    let key_bytes = [0x42u8; 32];
    let mut blob = Vec::new();
    blob.extend_from_slice(&(key_type.len() as u32).to_be_bytes());
    blob.extend_from_slice(key_type);
    blob.extend_from_slice(&(key_bytes.len() as u32).to_be_bytes());
    blob.extend_from_slice(&key_bytes);
    let b64 = STANDARD.encode(&blob);
    let fp = ssh_host_key_fingerprint(&blob);
    (format!("db.internal ssh-ed25519 {b64} ops@db"), fp)
}

#[test]
fn reference_parsing_single_pass_replacement_and_host_keys() {
    let text = "helm {{ .Values.name }} {{ global.variables.HOST }} {{local.variables.TAG}} {{runbookSecrets.LEGACY}}";
    let refs = find_runbook_variable_references(text);
    assert_eq!(
        refs,
        vec![
            RunbookVariableReference {
                scope: RunbookVariableScope::Global,
                name: "HOST".to_string(),
            },
            RunbookVariableReference {
                scope: RunbookVariableScope::Local,
                name: "TAG".to_string(),
            },
            RunbookVariableReference {
                scope: RunbookVariableScope::Global,
                name: "LEGACY".to_string(),
            },
        ]
    );

    // Single-pass replacement never re-expands placeholder-looking values.
    let replaced = replace_runbook_variable_references(
        "{{global.variables.A}} {{global.variables.B}} {{ .Values.keep }}",
        |r| match r.name.as_str() {
            "A" => Some("{{global.variables.B}}"),
            "B" => Some("SECOND"),
            _ => None,
        },
    );
    assert_eq!(replaced, "{{global.variables.B}} SECOND {{ .Values.keep }}");

    // Single-reference validation for secret-only fields.
    assert!(parse_single_runbook_variable_reference("  {{global.variables.SSH_KEY}}  ").is_some());
    assert!(
        parse_single_runbook_variable_reference("prefix {{global.variables.SSH_KEY}}").is_none()
    );
    assert!(parse_single_runbook_variable_reference("raw-password").is_none());

    // Private key detection (PEM + PuTTY vs password).
    assert!(is_ssh_private_key(
        "-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----"
    ));
    assert!(is_ssh_private_key("PuTTY-User-Key-File-2: ssh-rsa\n..."));
    assert!(!is_ssh_private_key("plain-password-123"));

    // SSH host key parsing (public key blob + fingerprint).
    let (pub_line, expected_fp) = make_ed25519_public_key_line();
    assert_eq!(get_ssh_host_key_problem(&pub_line), None);
    let keys = get_pinned_ssh_host_keys(&pub_line);
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].fingerprint, expected_fp);
    assert_eq!(keys[0].key_type.as_deref(), Some("ssh-ed25519"));
    assert!(get_ssh_host_key_problem("not-a-valid-host-key").is_some());

    // Exact Node problem ordering & wording.
    let msg = describe_runbook_variable_problems(&[
        RunbookVariableProblem {
            reference: RunbookVariableReference {
                scope: RunbookVariableScope::Global,
                name: "SECRET_A".to_string(),
            },
            reason: RunbookVariableProblemReason::NotForGlobalRunners,
        },
        RunbookVariableProblem {
            reference: RunbookVariableReference {
                scope: RunbookVariableScope::Global,
                name: "MISSING_G".to_string(),
            },
            reason: RunbookVariableProblemReason::Missing,
        },
    ]);
    assert!(msg.starts_with("This step names variables it cannot use, so it was not run: "));
    assert!(msg.contains("there is no global variable named \"MISSING_G\""));
    assert!(msg.contains("global Runners may not use the secret \"SECRET_A\""));
    assert!(msg.find("MISSING_G") < msg.find("SECRET_A"));
}

#[test]
fn prepare_job_variables_builds_ssh_and_kubeconfig_credentials_and_refuses_violations() -> TestResult
{
    let project_id = Uuid::new_v4();
    let runbook_id = Uuid::new_v4();
    let runner_id = Uuid::new_v4();
    let other_runner_id = Uuid::new_v4();
    let pem_key =
        "-----BEGIN OPENSSH PRIVATE KEY-----\nSECRETKEYDATA\n-----END OPENSSH PRIVATE KEY-----";
    let passphrase = "key-passphrase-secret";
    let kubeconfig_yaml =
        "apiVersion: v1\nkind: Config\nusers:\n- name: ops\n  user:\n    token: k8s-secret-tok\n";
    let (pub_line, expected_fp) = make_ed25519_public_key_line();

    let records = vec![
        RunbookVariableRecord {
            id: Uuid::new_v4(),
            project_id,
            runbook_id: None,
            name: "DB_HOST".to_string(),
            is_secret: false,
            value: Some("db.prod.internal".to_string()),
            secret_value: None,
            is_available_to_global_runners: false,
            allow_all_project_runners: false,
            runner_ids: Vec::new(),
        },
        RunbookVariableRecord {
            id: Uuid::new_v4(),
            project_id,
            runbook_id: Some(runbook_id),
            name: "SSH_KEY".to_string(),
            is_secret: true,
            value: None,
            secret_value: Some(pem_key.to_string()),
            is_available_to_global_runners: false,
            allow_all_project_runners: false,
            runner_ids: vec![runner_id],
        },
        RunbookVariableRecord {
            id: Uuid::new_v4(),
            project_id,
            runbook_id: None,
            name: "SSH_PASS".to_string(),
            is_secret: true,
            value: None,
            secret_value: Some(passphrase.to_string()),
            is_available_to_global_runners: false,
            allow_all_project_runners: false,
            runner_ids: vec![runner_id],
        },
        RunbookVariableRecord {
            id: Uuid::new_v4(),
            project_id,
            runbook_id: None,
            name: "KUBECONFIG".to_string(),
            is_secret: true,
            value: None,
            secret_value: Some(kubeconfig_yaml.to_string()),
            is_available_to_global_runners: false,
            allow_all_project_runners: false,
            runner_ids: vec![runner_id],
        },
    ];

    // 1. SSH step with private key, passphrase, global host variable, and pinned public key.
    let ssh_job = RunnerJob {
        job_id: Uuid::new_v4(),
        project_id,
        runbook_execution_id: Some(Uuid::new_v4()),
        runner_id: Some(runner_id),
        kubernetes_ai_agent_id: None,
        resource_ai_agent_id: None,
        cluster_identifier: None,
        resource_identifier: None,
        origin: RunnerJobOrigin::Runbook,
        step_id: "ssh-1".to_string(),
        step_type: RunbookStepType::Ssh,
        status: RunnerJobStatus::Claimed,
        script: String::new(),
        payload: json!({
            "host": "{{global.variables.DB_HOST}}",
            "username": "ops",
            "port": 2222,
            "signIn": "{{local.variables.SSH_KEY}}",
            "passphrase": "{{global.variables.SSH_PASS}}",
            "script": "systemctl status postgres",
            "hostKey": pub_line,
        }),
        inputs: json!({}),
        trigger: None,
        timeout_in_ms: 30_000,
        created_at: Utc::now(),
        claimed_at: Some(Utc::now()),
        lease_expires_at: None,
        resolved_secret_values: Vec::new(),
        result: None,
    };

    match prepare_job_variables(
        &ssh_job,
        project_id,
        Some(runbook_id),
        RunbookVariableAccess::ProjectRunner { runner_id },
        &records,
    ) {
        PreparedJobVariables::Ready {
            script,
            payload,
            credential,
            secret_values,
        } => {
            assert_eq!(script, "");
            assert_eq!(payload["host"], json!("db.prod.internal"));
            assert_eq!(payload["port"], json!(2222));
            assert_eq!(payload["command"], json!("systemctl status postgres"));
            let cred = credential.ok_or("SSH credential expected")?;
            assert_eq!(cred["credentialType"], json!(SSH_CREDENTIAL_TYPE));
            assert_eq!(cred["hostname"], json!("db.prod.internal"));
            assert_eq!(cred["port"], json!(2222));
            assert_eq!(cred["privateKey"], json!(pem_key));
            assert_eq!(cred["passphrase"], json!(passphrase));
            assert_eq!(cred["hostKeys"][0]["fingerprint"], json!(expected_fp));
            assert_eq!(cred["hostKeys"][0]["keyType"], json!("ssh-ed25519"));
            assert!(secret_values.iter().any(|s| s == pem_key));
            assert!(secret_values.iter().any(|s| s == passphrase));
        }
        PreparedJobVariables::Refused { refusal } => {
            return Err(format!("unexpected refusal: {refusal}").into());
        }
    }

    // 2. Unauthorized Runner is refused on secret variable ACL.
    match prepare_job_variables(
        &ssh_job,
        project_id,
        Some(runbook_id),
        RunbookVariableAccess::ProjectRunner {
            runner_id: other_runner_id,
        },
        &records,
    ) {
        PreparedJobVariables::Refused { refusal } => {
            assert!(refusal.contains("this Runner may not use the secrets"));
            assert!(!refusal.contains("SECRETKEYDATA"));
        }
        PreparedJobVariables::Ready { .. } => {
            return Err("unauthorized runner must be refused".into());
        }
    }

    // 3. Plain variable in secret-only field (`signIn`) is refused with NotSecret.
    let mut bad_ssh = ssh_job.clone();
    bad_ssh.payload["signIn"] = json!("{{global.variables.DB_HOST}}");
    bad_ssh.payload["passphrase"] = json!("");
    match prepare_job_variables(
        &bad_ssh,
        project_id,
        Some(runbook_id),
        RunbookVariableAccess::ProjectRunner { runner_id },
        &records,
    ) {
        PreparedJobVariables::Refused { refusal } => {
            assert!(refusal.contains("is not a secret variable"));
        }
        PreparedJobVariables::Ready { .. } => {
            return Err("plain variable in signIn must be refused".into());
        }
    }

    // 4. Kubernetes step builds Kubeconfig credential.
    let mut k8s_job = ssh_job;
    k8s_job.step_type = RunbookStepType::Kubernetes;
    k8s_job.payload = json!({
        "kubeconfig": "{{global.variables.KUBECONFIG}}",
        "script": "kubectl get pods -n {{global.variables.DB_HOST}}",
    });
    match prepare_job_variables(
        &k8s_job,
        project_id,
        Some(runbook_id),
        RunbookVariableAccess::ProjectRunner { runner_id },
        &records,
    ) {
        PreparedJobVariables::Ready {
            payload,
            credential,
            secret_values,
            ..
        } => {
            assert_eq!(
                payload["script"],
                json!("kubectl get pods -n db.prod.internal")
            );
            let cred = credential.ok_or("Kubeconfig credential expected")?;
            assert_eq!(cred["credentialType"], json!(KUBECONFIG_CREDENTIAL_TYPE));
            assert_eq!(cred["kubeconfig"], json!(kubeconfig_yaml));
            assert!(secret_values.iter().any(|s| s == kubeconfig_yaml));
        }
        PreparedJobVariables::Refused { refusal } => {
            return Err(format!("unexpected refusal: {refusal}").into());
        }
    }
    Ok(())
}

/// A step is not run when its variables come to more than there is room for, each as often as it
/// is named.
#[tokio::test]
async fn a_step_whose_variables_come_to_too_much_is_not_run() -> TestResult {
    const REFUSAL: &str = "This step was not run: with the values of its variables it would come to more than 16 MB of text. Name a long value less often, or shorten it.";
    let (project_id, runbook_id) = (Uuid::new_v4(), Uuid::new_v4());
    let report = "x".repeat(1024 * 1024);
    let records = vec![RunbookVariableRecord {
        id: Uuid::new_v4(),
        project_id,
        runbook_id: None,
        name: "REPORT".to_string(),
        is_secret: false,
        value: Some(report.clone()),
        secret_value: None,
        is_available_to_global_runners: true,
        allow_all_project_runners: true,
        runner_ids: Vec::new(),
    }];
    let named = |times: usize| "{{global.variables.REPORT}}".repeat(times);

    let runner_id = Uuid::new_v4();
    let prepared = |times: usize| {
        let job = RunnerJob {
            job_id: Uuid::new_v4(),
            project_id,
            runbook_execution_id: Some(Uuid::new_v4()),
            runner_id: Some(runner_id),
            kubernetes_ai_agent_id: None,
            resource_ai_agent_id: None,
            cluster_identifier: None,
            resource_identifier: None,
            origin: RunnerJobOrigin::Runbook,
            step_id: "bash-1".to_string(),
            step_type: RunbookStepType::Bash,
            status: RunnerJobStatus::Claimed,
            script: named(times),
            payload: json!({}),
            inputs: json!({}),
            trigger: None,
            timeout_in_ms: 30_000,
            created_at: Utc::now(),
            claimed_at: Some(Utc::now()),
            lease_expires_at: None,
            resolved_secret_values: Vec::new(),
            result: None,
        };
        let access = RunbookVariableAccess::ProjectRunner { runner_id };
        match prepare_job_variables(&job, project_id, Some(runbook_id), access, &records) {
            PreparedJobVariables::Ready { script, .. } => Ok(script.len()),
            PreparedJobVariables::Refused { refusal } => Err(refusal),
        }
    };
    assert_eq!(prepared(16), Ok(16 * report.len()));
    assert_eq!(prepared(17), Err(REFUSAL.to_string()));

    let step: RunbookStep = serde_json::from_value(json!({
        "id": "http-1",
        "type": "HttpRequest",
        "title": "Send the report",
        "order": 1,
        "config": {
            "url": "https://reports.invalid/",
            "method": "POST",
            "body": named(17),
        }
    }))?;
    let context = HttpStepExecutionContext {
        project_id,
        runbook_id,
        variable_records: records.clone(),
        variable_load_error: None,
    };
    let result = DefaultWorkerStepExecutor::default()
        .execute_http_step_with_context(&context, &step)
        .await;
    assert_eq!(result.error_message.as_deref(), Some(REFUSAL));
    Ok(())
}

#[tokio::test]
async fn claim_next_job_fills_variables_builds_credentials_and_refuses_acl_violations_in_memory(
) -> TestResult {
    let project_id = Uuid::new_v4();
    let runbook_id = Uuid::new_v4();
    let allowed_runner = Uuid::new_v4();
    let denied_runner = Uuid::new_v4();
    let global_runner = Uuid::new_v4();

    let (engine, _queue) = RunbookExecutionEngine::in_memory();
    let engine = Arc::new(engine);
    let state = Arc::new(RunbookServerState::new(Arc::clone(&engine)));

    for (id, key, is_global) in [
        (allowed_runner, "allowed-key", false),
        (denied_runner, "denied-key", false),
        (global_runner, "global-key", true),
    ] {
        state.upsert_runner(RegisteredRunner {
            id,
            project_id: (!is_global).then_some(project_id),
            key: key.to_string(),
            is_global_runner: is_global,
            is_kubernetes_agent: false,
            cluster_identifier: None,
            capabilities: RunnerCapabilitySet {
                can_run_runbooks: true,
                can_run_code_fix_tasks: false,
                can_run_ai_commands: true,
            },
            version: Some("18.8.0".to_string()),
            host_info: json!({}),
            takes_code_fixes: None,
            connection_status: RunnerConnectionStatus::Connected,
            last_alive: Some(Utc::now()),
        });
    }

    let ssh_secret = "super-secret-ssh-pass-777";
    let global_secret = "global-js-secret-888";
    engine.upsert_runbook_variable(RunbookVariableRecord {
        id: Uuid::new_v4(),
        project_id,
        runbook_id: None,
        name: "HOST".to_string(),
        is_secret: false,
        value: Some("web-01.internal".to_string()),
        secret_value: None,
        is_available_to_global_runners: false,
        allow_all_project_runners: false,
        runner_ids: Vec::new(),
    });
    engine.upsert_runbook_variable(RunbookVariableRecord {
        id: Uuid::new_v4(),
        project_id,
        runbook_id: Some(runbook_id),
        name: "WEB_PASS".to_string(),
        is_secret: true,
        value: None,
        secret_value: Some(ssh_secret.to_string()),
        is_available_to_global_runners: false,
        allow_all_project_runners: false,
        runner_ids: vec![allowed_runner],
    });
    engine.upsert_runbook_variable(RunbookVariableRecord {
        id: Uuid::new_v4(),
        project_id,
        runbook_id: None,
        name: "PRIVATE_TOKEN".to_string(),
        is_secret: true,
        value: None,
        secret_value: Some(global_secret.to_string()),
        is_available_to_global_runners: false,
        allow_all_project_runners: false,
        runner_ids: vec![allowed_runner],
    });

    // Register a runbook so local variables resolve via execution -> runbookId.
    let step = RunbookStep {
        id: "ssh-step".to_string(),
        name: "SSH Restart".to_string(),
        step_type: RunbookStepType::Ssh.into(),
        script: String::new(),
        payload: json!({
            "host": "{{global.variables.HOST}}",
            "username": "deploy",
            "signIn": "{{local.variables.WEB_PASS}}",
            "script": "echo restarting {{global.variables.HOST}}",
        }),
        runner_id: Some(allowed_runner),
        claim_timeout_ms: None,
        timeout_in_ms: 30_000,
        continue_on_error: false,
        order: None,
        require_approval_before_running: false,
        require_approval: false,
    };
    engine.upsert_runbook(Runbook {
        id: runbook_id,
        project_id,
        name: "Restart Web".to_string(),
        is_enabled: true,
        is_webhook_enabled: false,
        webhook_secret_key: None,
        steps: vec![step],
        next_scheduled_run_at: None,
        schedule_interval_secs: None,
    });
    let exec = engine
        .start_execution(
            StartRunbookRequest {
                runbook_id,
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
    engine.run_execution(exec.id, Utc::now()).await?;

    let router = build_router(Arc::clone(&state));
    let (status, claimed) = post_json(
        &router,
        "/runner-ingest/claim-next-job",
        &[],
        json!({
            "agentId": allowed_runner,
            "agentKey": "allowed-key",
            "features": ["kubectl-script", "ssh-host-key", "mcp-proxy"],
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let job_id: Uuid = claimed["job"]["jobId"]
        .as_str()
        .ok_or("missing jobId")?
        .parse()?;
    assert_eq!(claimed["job"]["credential"]["credentialType"], json!("SSH"));
    assert_eq!(
        claimed["job"]["credential"]["hostname"],
        json!("web-01.internal")
    );
    assert_eq!(claimed["job"]["credential"]["password"], json!(ssh_secret));
    assert_eq!(
        claimed["job"]["payload"]["script"],
        json!("echo restarting web-01.internal")
    );
    assert_eq!(claimed["job"]["secretValues"], json!([ssh_secret]));

    // Server-side double-redaction scrubs the resolved variable secret on result submission.
    let (res_status, _) = post_json(
        &router,
        &format!("/runner-ingest/job/{job_id}/result"),
        &[],
        json!({
            "agentId": allowed_runner,
            "agentKey": "allowed-key",
            "success": true,
            "output": format!("leaked {ssh_secret} here"),
        }),
    )
    .await?;
    assert_eq!(res_status, StatusCode::OK);
    let stored_job = engine.get_job(job_id).ok_or("stored job")?;
    let stored_output = stored_job
        .result
        .as_ref()
        .map(|r| r.output.as_str())
        .unwrap_or("");
    assert!(!stored_output.contains(ssh_secret));
    assert!(stored_output.contains("[REDACTED]"));

    // Global Runner claiming a JS step with `isAvailableToGlobalRunners = false` is refused at claim.
    let js_job_id = Uuid::new_v4();
    engine.upsert_job(
        RunnerJob {
            job_id: js_job_id,
            project_id,
            runbook_execution_id: None,
            runner_id: None,
            kubernetes_ai_agent_id: None,
            resource_ai_agent_id: None,
            cluster_identifier: None,
            resource_identifier: None,
            origin: RunnerJobOrigin::Runbook,
            step_id: "js-global".to_string(),
            step_type: RunbookStepType::JavaScript,
            status: RunnerJobStatus::Pending,
            script: "return '{{global.variables.PRIVATE_TOKEN}}';".to_string(),
            payload: json!({}),
            inputs: json!({}),
            trigger: None,
            timeout_in_ms: 30_000,
            created_at: Utc::now(),
            claimed_at: None,
            lease_expires_at: None,
            resolved_secret_values: Vec::new(),
            result: None,
        },
        None,
    );
    let (g_status, g_body) = post_json(
        &router,
        "/runner-ingest/claim-next-job",
        &[],
        json!({
            "agentId": global_runner,
            "agentKey": "global-key",
            "stepTypes": ["JavaScript"],
        }),
    )
    .await?;
    assert_eq!(g_status, StatusCode::OK);
    assert_eq!(g_body, json!({ "job": null }));
    let failed_js = engine.get_job(js_job_id).ok_or("js job")?;
    assert_eq!(failed_js.status, RunnerJobStatus::Failed);
    let err_msg = failed_js
        .result
        .as_ref()
        .and_then(|r| r.error_message.as_deref())
        .unwrap_or("");
    assert!(err_msg.contains("global Runners may not use the secret \"PRIVATE_TOKEN\""));
    assert!(!err_msg.contains(global_secret));

    // AI-composed command with legacy credentialId fails with REMOVED_CREDENTIAL_COMMAND_REFUSAL.
    let ai_job_id = Uuid::new_v4();
    engine.upsert_job(
        RunnerJob {
            job_id: ai_job_id,
            project_id,
            runbook_execution_id: None,
            runner_id: Some(denied_runner),
            kubernetes_ai_agent_id: None,
            resource_ai_agent_id: None,
            cluster_identifier: None,
            resource_identifier: None,
            origin: RunnerJobOrigin::AiRemediation,
            step_id: "ai-legacy".to_string(),
            step_type: RunbookStepType::Ssh,
            status: RunnerJobStatus::Pending,
            script: String::new(),
            payload: json!({ "credentialId": Uuid::new_v4().to_string(), "script": "uptime" }),
            inputs: json!({}),
            trigger: None,
            timeout_in_ms: 30_000,
            created_at: Utc::now(),
            claimed_at: None,
            lease_expires_at: None,
            resolved_secret_values: Vec::new(),
            result: None,
        },
        None,
    );
    let (_, ai_body) = post_json(
        &router,
        "/runner-ingest/claim-next-job",
        &[],
        json!({ "agentId": denied_runner, "agentKey": "denied-key" }),
    )
    .await?;
    assert_eq!(ai_body, json!({ "job": null }));
    let failed_ai = engine.get_job(ai_job_id).ok_or("ai job")?;
    assert_eq!(
        failed_ai
            .result
            .as_ref()
            .and_then(|r| r.error_message.as_deref()),
        Some(REMOVED_CREDENTIAL_COMMAND_REFUSAL)
    );
    Ok(())
}

#[tokio::test]
async fn live_pg_runbook_variable_store_encryption_rotation_and_claim_credentials() -> TestResult {
    let (_db, pool) = match ou_db_pg::testing::fresh_pool().await {
        Ok(Some(pair)) => pair,
        Ok(None) if std::env::var("OU_TEST_REQUIRE_SERVICES").ok().as_deref() != Some("1") => {
            return Ok(());
        }
        Ok(None) => return Err("OU_TEST_PG_URL is required".into()),
        Err(err) if std::env::var("OU_TEST_REQUIRE_SERVICES").ok().as_deref() != Some("1") => {
            eprintln!("skipping live PG test: {err}");
            return Ok(());
        }
        Err(err) => return Err(err.into()),
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;

    let project_id = Uuid::new_v4();
    let slug = format!("rb-vars-{}", &project_id.simple().to_string()[..8]);
    sqlx::query(
        r#"
        INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
        VALUES ($1, NOW(), NOW(), 1, 'Runbook Variables Project', $2)
        "#,
    )
    .bind(project_id)
    .bind(&slug)
    .execute(&pool)
    .await?;

    let current_enc = "current-encryption-secret-32chars-xyz";
    let prev_enc = "previous-encryption-secret-32chars-abc";
    let store = Arc::new(
        PgRunbookStore::new(pool.clone())
            .with_encryption_secrets(current_enc, Some(prev_enc.to_string())),
    );
    // Verify PgRunbookStore Debug never leaks encryption secrets (#13915).
    let store_debug = format!("{store:?}");
    assert!(!store_debug.contains(current_enc));
    assert!(!store_debug.contains(prev_enc));
    assert!(store_debug.contains("encryption_secret_set: true"));

    let pg_server = PgRunbookServerState::with_store(
        Arc::clone(&store),
        Arc::new(DefaultWorkerStepExecutor::default()),
        ServerSecurityConfig::default(),
        None,
        None,
        "rb-var-test:",
        Arc::new(ou_cache::LocalCacheBackend::new(64)),
    );
    let router = pg_server.router();

    let runner_id = Uuid::new_v4();
    let runner_key = "pg-vars-runner-key";
    store
        .upsert_runner(&RegisteredRunner {
            id: runner_id,
            project_id: Some(project_id),
            key: runner_key.to_string(),
            is_global_runner: false,
            is_kubernetes_agent: false,
            cluster_identifier: None,
            capabilities: RunnerCapabilitySet {
                can_run_runbooks: true,
                can_run_code_fix_tasks: false,
                can_run_ai_commands: false,
            },
            version: Some("18.8.0".to_string()),
            host_info: json!({}),
            takes_code_fixes: None,
            connection_status: RunnerConnectionStatus::Connected,
            last_alive: Some(Utc::now()),
        })
        .await?;

    // Seed an encrypted RunbookVariable (kubeconfig) via upsert_runbook_variable.
    let kube_yaml = "apiVersion: v1\nkind: Config\nclusters: []\n";
    let kube_var_id = Uuid::new_v4();
    store
        .upsert_runbook_variable(&RunbookVariableRecord {
            id: kube_var_id,
            project_id,
            runbook_id: None,
            name: "PROD_KUBECONFIG".to_string(),
            is_secret: true,
            value: None,
            secret_value: Some(kube_yaml.to_string()),
            is_available_to_global_runners: false,
            allow_all_project_runners: false,
            runner_ids: vec![runner_id],
        })
        .await?;

    // Verify the column at rest in PostgreSQL is actually encrypted ciphertext, not plaintext!
    let raw_db_secret: String =
        sqlx::query_scalar(r#"SELECT "secretValue" FROM "RunbookVariable" WHERE "_id" = $1"#)
            .bind(kube_var_id)
            .fetch_one(&pool)
            .await?;
    assert!(raw_db_secret.starts_with("U2FsdGVkX1"));
    assert!(!raw_db_secret.contains("apiVersion"));

    // Seed a second secret encrypted with the PREVIOUS key to prove rotation decryption works.
    let rotated_secret = "rotated-secret-value-999";
    let rotated_var_id = Uuid::new_v4();
    let rotated_ct = encrypt(rotated_secret, prev_enc);
    sqlx::query(
        r#"
        INSERT INTO "RunbookVariable" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "isSecret", "secretValue", "isAvailableToGlobalRunners")
        VALUES ($1, NOW(), NOW(), 1, $2, 'ROTATED_TOKEN', true, $3, false)
        "#,
    )
    .bind(rotated_var_id)
    .bind(project_id)
    .bind(&rotated_ct)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "RunbookVariableRunner" ("runbookVariableId", "runnerId") VALUES ($1, $2)"#,
    )
    .bind(rotated_var_id)
    .bind(runner_id)
    .execute(&pool)
    .await?;

    // Enqueue a Kubernetes script job in PostgreSQL referencing both variables.
    let job = RunnerJob {
        job_id: Uuid::new_v4(),
        project_id,
        runbook_execution_id: None,
        runner_id: Some(runner_id),
        kubernetes_ai_agent_id: None,
        resource_ai_agent_id: None,
        cluster_identifier: None,
        resource_identifier: None,
        origin: RunnerJobOrigin::Runbook,
        step_id: "k8s-step".to_string(),
        step_type: RunbookStepType::Kubernetes,
        status: RunnerJobStatus::Pending,
        script: String::new(),
        payload: json!({
            "kubeconfig": "{{global.variables.PROD_KUBECONFIG}}",
            "script": "kubectl get pods --token={{global.variables.ROTATED_TOKEN}}",
        }),
        inputs: json!({}),
        trigger: Some("Manual".to_string()),
        timeout_in_ms: 30_000,
        created_at: Utc::now(),
        claimed_at: None,
        lease_expires_at: None,
        resolved_secret_values: Vec::new(),
        result: None,
    };
    store.upsert_job(&job, None, None).await?;

    let (status, claimed) = post_json(
        &router,
        "/runner-ingest/claim-next-job",
        &[],
        json!({
            "agentId": runner_id,
            "agentKey": runner_key,
            "features": ["kubectl-script", "ssh-host-key", "mcp-proxy"],
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(claimed["job"]["jobId"], json!(job.job_id.to_string()));
    assert_eq!(
        claimed["job"]["credential"]["credentialType"],
        json!(KUBECONFIG_CREDENTIAL_TYPE)
    );
    assert_eq!(claimed["job"]["credential"]["kubeconfig"], json!(kube_yaml));
    assert_eq!(
        claimed["job"]["payload"]["script"],
        json!(format!("kubectl get pods --token={rotated_secret}"))
    );
    let secrets = claimed["job"]["secretValues"]
        .as_array()
        .ok_or("secretValues array")?;
    assert!(secrets.contains(&json!(kube_yaml)));
    assert!(secrets.contains(&json!(rotated_secret)));
    Ok(())
}

/// A runbook's step that names a variable its runbooks do not have gets the workflow variable of
/// that name (`RunbookVariableResolver.resolve`). A secret one, as an OAuth 2.0 access token
/// always is, reaches OneUptime's own HTTP steps and every Runner of the project, which redact it
/// from what they print, and no global Runner. A runbook variable of the same name comes first,
/// with the Runners it lists.
#[tokio::test]
async fn a_projects_own_runners_use_its_workflow_variables() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let encryption_secret = concat!("shared-variables", "-secret");
    let store =
        Arc::new(PgRunbookStore::new(pool.clone()).with_encryption_secret(encryption_secret));
    let server = PgRunbookServerState::with_store(
        Arc::clone(&store),
        Arc::new(DefaultWorkerStepExecutor::default()),
        ServerSecurityConfig::default(),
        None,
        None,
        "shared-variables-test:",
        Arc::new(ou_cache::LocalCacheBackend::new(64)),
    );
    let router = server.router();

    let (project_id, other_project_id) = (Uuid::new_v4(), Uuid::new_v4());
    for project in [project_id, other_project_id] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Shop', $2)"#,
        )
        .bind(project)
        .bind(format!("shop-{project}"))
        .execute(&pool)
        .await?;
    }
    let workflow_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Workflow" ("_id", "projectId", "name", "slug", "graph", "version")
           VALUES ($1, $2, 'Nightly', $3, '{}'::jsonb, 1)"#,
    )
    .bind(workflow_id)
    .bind(project_id)
    .bind(format!("nightly-{workflow_id}"))
    .execute(&pool)
    .await?;
    let runner_id = Uuid::new_v4();
    let runner_key = "shared-variables-runner-key";
    store
        .upsert_runner(&RegisteredRunner {
            id: runner_id,
            project_id: Some(project_id),
            key: runner_key.to_string(),
            is_global_runner: false,
            is_kubernetes_agent: false,
            cluster_identifier: None,
            capabilities: RunnerCapabilitySet {
                can_run_runbooks: true,
                can_run_code_fix_tasks: false,
                can_run_ai_commands: false,
            },
            version: Some("18.8.0".to_string()),
            host_info: json!({}),
            takes_code_fixes: None,
            connection_status: RunnerConnectionStatus::Connected,
            last_alive: Some(Utc::now()),
        })
        .await?;

    // As the workflow variables' own form saves them: an OAuth 2.0 one is not marked secret and
    // has no content, and its token is encrypted.
    let token = encrypt("access-token-1", encryption_secret);
    // Somebody typed a ciphertext that they have seen: it is that text, and never what it is the
    // ciphertext of.
    let typed = encrypt("the password of another", encryption_secret);
    let no_workflow = None::<Uuid>;
    for (project, workflow, name, is_secret, content, variable_type, access_token) in [
        (
            project_id,
            no_workflow,
            "REGION",
            false,
            "eu",
            "Static",
            None,
        ),
        (
            project_id,
            no_workflow,
            "PASSWORD",
            true,
            "hunter-22",
            "Static",
            None,
        ),
        (
            project_id,
            no_workflow,
            "TYPED",
            true,
            typed.as_str(),
            "Static",
            None,
        ),
        (
            project_id,
            no_workflow,
            "API_TOKEN",
            false,
            "",
            "OAuth 2.0",
            Some(&token),
        ),
        (
            project_id,
            no_workflow,
            "NOT_FETCHED",
            false,
            "",
            "OAuth 2.0",
            None,
        ),
        (
            project_id,
            no_workflow,
            "LISTED",
            true,
            "of the workflows",
            "Static",
            None,
        ),
        (
            project_id,
            Some(workflow_id),
            "NIGHTLY",
            false,
            "of one workflow",
            "Static",
            None,
        ),
        (
            other_project_id,
            no_workflow,
            "ELSEWHERE",
            false,
            "of another",
            "Static",
            None,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "WorkflowVariable"
               ("_id", "version", "projectId", "workflowId", "name", "isSecret", "content",
                "variableType", "oauthAccessToken")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(workflow)
        .bind(name)
        .bind(is_secret)
        .bind(content)
        .bind(variable_type)
        .bind(access_token)
        .execute(&pool)
        .await?;
    }
    store
        .upsert_runbook_variable(&RunbookVariableRecord {
            id: Uuid::new_v4(),
            project_id,
            runbook_id: None,
            name: "LISTED".to_string(),
            is_secret: true,
            value: None,
            secret_value: Some("of the runbooks".to_string()),
            is_available_to_global_runners: false,
            allow_all_project_runners: false,
            runner_ids: Vec::new(),
        })
        .await?;

    let names = [
        "REGION",
        "PASSWORD",
        "TYPED",
        "API_TOKEN",
        "NOT_FETCHED",
        "LISTED",
        "NIGHTLY",
        "ELSEWHERE",
    ];
    let references = names.map(|name| RunbookVariableReference {
        scope: RunbookVariableScope::Global,
        name: name.to_string(),
    });
    let records = store
        .load_runbook_variables(project_id, None, &references)
        .await?;
    // Each variable's value for who asks, or why it has none.
    let resolved = |access: RunbookVariableAccess| {
        let resolution =
            ou_runbook::resolve_runbook_variables(project_id, None, &references, access, &records);
        let answers = references.clone().map(|reference| {
            let problem = resolution
                .problems
                .iter()
                .find(|problem| problem.reference == reference);
            match problem {
                Some(problem) => Err(problem.reason),
                None => Ok(resolution.variables[&reference.key()].value.clone()),
            }
        });
        (answers, resolution.secret_values)
    };
    let value = |value: &str| Ok(value.to_string());
    let missing = || Err(RunbookVariableProblemReason::Missing);
    let no_value = || Err(RunbookVariableProblemReason::NoValue);
    let not_for = Err;
    let (password, token) = ("hunter-22", "access-token-1");
    assert_eq!(
        resolved(RunbookVariableAccess::Server),
        (
            [
                value("eu"),
                value(password),
                value(&typed),
                value(token),
                no_value(),
                value("of the runbooks"),
                missing(),
                missing(),
            ],
            [password, &typed, token, "of the runbooks"]
                .map(String::from)
                .to_vec(),
        )
    );
    assert_eq!(
        resolved(RunbookVariableAccess::ProjectRunner { runner_id }),
        (
            [
                value("eu"),
                value(password),
                value(&typed),
                value(token),
                no_value(),
                not_for(RunbookVariableProblemReason::NotForThisRunner),
                missing(),
                missing(),
            ],
            [password, &typed, token].map(String::from).to_vec(),
        )
    );
    let not_for_global = || not_for(RunbookVariableProblemReason::NotForGlobalRunners);
    assert_eq!(
        resolved(RunbookVariableAccess::GlobalRunner),
        (
            [
                value("eu"),
                not_for_global(),
                not_for_global(),
                not_for_global(),
                not_for_global(),
                not_for_global(),
                missing(),
                missing(),
            ],
            Vec::new(),
        )
    );

    // The project's Runner takes a step that names them, with the secrets it is to redact; the
    // server redacts the same ones from what the step reports.
    let script = "login {{global.variables.PASSWORD}} {{global.variables.API_TOKEN}}";
    let job = RunnerJob {
        job_id: Uuid::new_v4(),
        project_id,
        runbook_execution_id: None,
        runner_id: Some(runner_id),
        kubernetes_ai_agent_id: None,
        resource_ai_agent_id: None,
        cluster_identifier: None,
        resource_identifier: None,
        origin: RunnerJobOrigin::Runbook,
        step_id: "bash-step".to_string(),
        step_type: RunbookStepType::Bash,
        status: RunnerJobStatus::Pending,
        script: script.to_string(),
        payload: json!({ "script": script }),
        inputs: json!({}),
        trigger: Some("Manual".to_string()),
        timeout_in_ms: 30_000,
        created_at: Utc::now(),
        claimed_at: None,
        lease_expires_at: None,
        resolved_secret_values: Vec::new(),
        result: None,
    };
    store.upsert_job(&job, None, None).await?;
    let claim = json!({ "agentId": runner_id, "agentKey": runner_key });
    let (status, claimed) = post_json(&router, "/runner-ingest/claim-next-job", &[], claim).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        claimed["job"]["script"],
        json!(format!("login {password} {token}"))
    );
    assert_eq!(claimed["job"]["secretValues"], json!([password, token]));
    assert_eq!(
        store.load_secret_values_for_job(&job).await?,
        [password, token]
    );
    Ok(())
}

/// A project that had runbook secrets before there were runbook variables. The old table still
/// holds each as it was on the day of the upgrade, `<name> before`; its variable is what holds
/// now, `<name> now`.
struct UpgradedProject {
    _database: ou_testkit::TestPgDatabase,
    pool: PgPool,
    store: Arc<PgRunbookStore>,
    engine: Arc<RunbookExecutionEngine>,
    router: Router,
    id: Uuid,
    own_runner: Uuid,
    global_runner: Uuid,
}

impl UpgradedProject {
    async fn new() -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        PgJobQueue::new(pool.clone()).ensure_schema().await?;
        let encryption_secret = concat!("upgraded-", "project-", "secret");
        let store =
            Arc::new(PgRunbookStore::new(pool.clone()).with_encryption_secret(encryption_secret));
        let server = PgRunbookServerState::with_store(
            Arc::clone(&store),
            Arc::new(DefaultWorkerStepExecutor::default()),
            ServerSecurityConfig::default(),
            None,
            None,
            "upgraded-project-test:",
            Arc::new(ou_cache::LocalCacheBackend::new(64)),
        );
        let project = json!({ "name": "Acme", "slug": "acme", "useGlobalRunners": true });
        let id = row(&pool, "Project", project).await?;
        let [own_runner, another_runner, global_runner] = [(); 3].map(|()| Uuid::new_v4());
        for runner in [own_runner, another_runner, global_runner] {
            let is_global_runner = runner == global_runner;
            store
                .upsert_runner(&RegisteredRunner {
                    id: runner,
                    project_id: (!is_global_runner).then_some(id),
                    key: format!("key-of-{runner}"),
                    is_global_runner,
                    is_kubernetes_agent: false,
                    cluster_identifier: None,
                    capabilities: RunnerCapabilitySet {
                        can_run_runbooks: true,
                        can_run_code_fix_tasks: false,
                        can_run_ai_commands: false,
                    },
                    version: Some("18.8.0".to_string()),
                    host_info: json!({}),
                    takes_code_fixes: None,
                    connection_status: RunnerConnectionStatus::Connected,
                    last_alive: Some(Utc::now()),
                })
                .await?;
        }
        for (name, runner_ids, is_available_to_global_runners) in [
            ("REPLACED", vec![own_runner], false),
            ("DELETED", vec![own_runner], false),
            ("OF_ANOTHER", vec![another_runner], false),
            ("FOR_GLOBAL", Vec::new(), true),
        ] {
            let before = json!({
                "projectId": id, "name": name, "isAvailableToGlobalRunners": false,
                "secretValue": encrypt(&format!("{name} before"), encryption_secret),
            });
            row(&pool, "RunbookSecret", before).await?;
            store
                .upsert_runbook_variable(&RunbookVariableRecord {
                    id: Uuid::new_v4(),
                    project_id: id,
                    runbook_id: None,
                    name: name.to_string(),
                    is_secret: true,
                    value: None,
                    secret_value: Some(format!("{name} now")),
                    is_available_to_global_runners,
                    allow_all_project_runners: false,
                    runner_ids,
                })
                .await?;
        }
        sqlx::query(r#"UPDATE "RunbookVariable" SET "deletedAt" = NOW() WHERE "name" = 'DELETED'"#)
            .execute(&pool)
            .await?;
        Ok(Some(Self {
            _database: database,
            engine: server.engine(),
            router: server.router(),
            pool,
            store,
            id,
            own_runner,
            global_runner,
        }))
    }

    /// Runs a runbook of one step, saved with `config` for `runner`, which then asks for a job:
    /// the job it is handed, and why the step failed if it did.
    async fn run_on(
        &self,
        runner: Uuid,
        mut config: Value,
    ) -> Result<(Value, Option<String>), Box<dyn std::error::Error>> {
        config["agentId"] = json!(runner);
        let step_type = match runner == self.global_runner {
            true => "JavaScript",
            false => "Bash",
        };
        let runbook = json!({
            "projectId": self.id, "name": "Rotate", "slug": Uuid::new_v4(), "isEnabled": true,
            "steps": [
                { "id": "use", "title": "Use", "type": step_type, "order": 1, "config": config },
            ],
        });
        let runbook_id = row(&self.pool, "Runbook", runbook).await?;
        let runbook = self.store.get_runbook(runbook_id).await?;
        self.engine.upsert_runbook(runbook.ok_or("no runbook")?);
        let request = StartRunbookRequest {
            runbook_id,
            project_id: self.id,
            trigger_type: RunbookTriggerType::Manual,
            trigger_details: None,
            inputs_body: None,
            raw_body_len: None,
            incident_id: None,
            alert_id: None,
            scheduled_maintenance_id: None,
            triggered_by_user_id: None,
        };
        let run = self.engine.start_execution(request, Utc::now()).await?.id;
        self.engine.run_execution(run, Utc::now()).await?;
        let ask = json!({ "agentId": runner, "agentKey": format!("key-of-{runner}") });
        let (status, answer) =
            post_json(&self.router, "/runner-ingest/claim-next-job", &[], ask).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let run = self.engine.run_execution(run, Utc::now()).await?;
        let failed_with = run.step_executions[0].error_message.clone();
        Ok((answer["job"].clone(), failed_with))
    }
}

/// Runbook secrets became secret runbook variables. A step that names one, in the old spelling
/// too, gets what the variable is now, on a Runner that the variable is for.
#[tokio::test]
async fn an_old_runbook_secret_is_what_its_variable_is_now() -> TestResult {
    let Some(project) = UpgradedProject::new().await? else {
        return Ok(());
    };
    let (own, global) = (project.own_runner, project.global_runner);
    for (runner, name, refused_with) in [
        (own, "REPLACED", None),
        (own, "DELETED", Some("there is no global variable named")),
        (
            own,
            "OF_ANOTHER",
            Some("this Runner may not use the secret"),
        ),
        (global, "FOR_GLOBAL", None),
        // The project's own Runner had it a moment ago.
        (
            global,
            "REPLACED",
            Some("global Runners may not use the secret"),
        ),
    ] {
        for spelling in ["global.variables", "runbookSecrets"] {
            let script = format!("use {{{{{spelling}.{name}}}}}");
            let (job, failed_with) = project.run_on(runner, json!({ "script": script })).await?;
            let Some(refusal) = refused_with else {
                let value = format!("{name} now");
                assert_eq!(job["script"], json!(format!("use {value}")), "{script}");
                assert_eq!(job["secretValues"], json!([value]), "{script}");
                assert_eq!(failed_with, None, "{script}");
                continue;
            };
            assert_eq!(job, Value::Null, "{script}");
            let failed_with = failed_with.ok_or("the step did not fail")?;
            assert!(
                failed_with.contains(&format!("{refusal} \"{name}\"")),
                "{script}: {failed_with}"
            );
        }
    }
    Ok(())
}

/// Braces that name no variable stay in a step as it was saved, whatever else is saved with it.
/// No secret comes along: not to the project's own Runner, and not to a global one after it.
#[tokio::test]
async fn a_step_gets_a_secret_only_by_naming_its_variable() -> TestResult {
    let Some(project) = UpgradedProject::new().await? else {
        return Ok(());
    };
    let names = ["REPLACED", "DELETED", "OF_ANOTHER", "FOR_GLOBAL"];
    let script = names
        .map(|name| format!("use {{{{variables.{name}}}}}"))
        .join("; ");
    for runner in [project.own_runner, project.global_runner] {
        let config = json!({ "script": script, "secretVariableNames": names });
        let (job, failed_with) = project.run_on(runner, config).await?;
        assert_eq!(job["script"], json!(script));
        assert_eq!(job["secretValues"], json!([]));
        assert!(!job.to_string().contains(" before"), "{job}");
        assert_eq!(failed_with, None);
    }
    Ok(())
}

/// What a job was handed is hidden in its Runner's answer also when somebody replaced or deleted
/// it since. Of the job itself the server keeps nothing meanwhile: the database holds it.
#[tokio::test]
async fn a_secret_changed_since_a_job_was_handed_it_is_hidden_in_the_answer() -> TestResult {
    let Some(project) = UpgradedProject::new().await? else {
        return Ok(());
    };
    let runner = project.own_runner;
    for change in [
        r#"UPDATE "RunbookVariable" SET "secretValue" = 'another' WHERE "name" = 'REPLACED'"#,
        r#"UPDATE "RunbookVariable" SET "deletedAt" = NOW() WHERE "name" = 'REPLACED'"#,
    ] {
        sqlx::query(r#"UPDATE "RunbookVariable" SET "secretValue" = $1 WHERE "name" = 'REPLACED'"#)
            .bind(encrypt(
                "REPLACED now",
                concat!("upgraded-", "project-", "secret"),
            ))
            .execute(&project.pool)
            .await?;
        let config = json!({ "script": "use {{global.variables.REPLACED}}" });
        let (job, failed_with) = project.run_on(runner, config).await?;
        assert_eq!(failed_with, None);
        assert_eq!(job["secretValues"], json!(["REPLACED now"]));
        let job: Uuid = job["jobId"].as_str().ok_or("no job")?.parse()?;
        assert!(project.engine.get_job(job).is_none());

        sqlx::query(change).execute(&project.pool).await?;
        let answer = json!({
            "agentId": runner, "agentKey": format!("key-of-{runner}"),
            "success": false, "output": "signed in with REPLACED now", "exitCode": 1,
            "errorMessage": "REPLACED now was refused",
        });
        let path = format!("/runner-ingest/job/{job}/result");
        let (status, taken) = post_json(&project.router, &path, &[], answer).await?;
        assert_eq!((status, &taken["accepted"]), (StatusCode::OK, &json!(true)));
        let stored =
            r#"SELECT "output" || ' / ' || "errorMessage" FROM "RunnerJob" WHERE "_id" = $1"#;
        let stored: String = sqlx::query_scalar(stored)
            .bind(job)
            .fetch_one(&project.pool)
            .await?;
        assert!(!stored.contains("REPLACED now"), "{change}: {stored}");
        assert!(stored.contains("signed in with"), "{change}: {stored}");
    }
    Ok(())
}
