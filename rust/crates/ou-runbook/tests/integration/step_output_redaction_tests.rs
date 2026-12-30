//! What becomes of a secret runbook variable, and of the Runner's own key, in
//! a step's stored output: Node's `redactSecretValues`
//! (`packages/Common/Types/Runbook/SecretOutputRedaction.ts`), run by the
//! server before it stores a result (`RunnerJobService.submitResult`).

use chrono::Utc;
use ou_runbook::{
    redact_secret_values, Runbook, RunbookExecutionEngine, RunbookStep, RunbookStepType,
    RunbookTriggerType, RunnerJobOrigin, RunnerJobResult, StartRunbookRequest,
};
use serde_json::json;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A private key of several lines: each long line is a secret on its own.
const KEY: &str = "-----BEGIN KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASC\ntoken: \"eyJhbGciOiJSUzI1NiIsImtpZCI6Ik\"\nserver: https://kubernetes.default.svc.cluster\n-----END KEY-----";

/// JSON writes its quote and its backslash with a `\` before each.
const PASSWORD: &str = r#"pa"ss\word"#;

/// A one-step Bash runbook run until its job is held by `runner`.
async fn held_bash_job(
    engine: &RunbookExecutionEngine,
    project_id: Uuid,
    runner: Uuid,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let now = Utc::now();
    let runbook = Runbook {
        id: Uuid::new_v4(),
        project_id,
        name: "Rotate the key".to_string(),
        is_enabled: true,
        is_webhook_enabled: false,
        webhook_secret_key: None,
        steps: vec![RunbookStep {
            id: "rotate".to_string(),
            name: "Rotate".to_string(),
            step_type: RunbookStepType::Bash.into(),
            script: "rotate the key".to_string(),
            payload: json!({}),
            runner_id: Some(runner),
            claim_timeout_ms: None,
            timeout_in_ms: 0,
            continue_on_error: false,
            order: None,
            require_approval_before_running: false,
            require_approval: false,
        }],
        next_scheduled_run_at: None,
        schedule_interval_secs: None,
    };
    engine.upsert_runbook(runbook.clone());
    let execution = engine
        .start_execution(
            StartRunbookRequest {
                runbook_id: runbook.id,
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
            now,
        )
        .await?;
    engine.run_execution(execution.id, now).await?;
    let job = engine
        .claim_next_runner_job(
            runner,
            false,
            &[RunnerJobOrigin::Runbook],
            &[RunbookStepType::Bash],
            now,
        )
        .ok_or("no job handed")?;
    Ok(job.job_id)
}

#[tokio::test]
async fn the_server_stores_a_steps_output_with_its_secrets_hidden() -> TestResult {
    let (engine, _queue) = RunbookExecutionEngine::in_memory();
    let project_id = Uuid::new_v4();
    let runner = Uuid::new_v4();
    let now = Utc::now();
    let job_id = held_bash_job(&engine, project_id, runner).await?;
    // As the claim route notes the secrets that it hands over with a job.
    let handed = [" hunter2 ", "123", KEY, PASSWORD].map(str::to_string);
    engine.set_job_resolved_secrets(job_id, handed.into());
    let printed = "password=hunter2 pin=123 \
         line=MIIEvQIBADANBgkqhkiG9w0BAQEFAASC \
         token=eyJhbGciOiJSUzI1NiIsImtpZCI6Ik \
         api=https://kubernetes.default.svc.cluster \
         key=runner-key-value-1234 \
         json=[\"pa\\\"ss\\\\word\"]";
    assert!(
        engine
            .submit_job_result(
                job_id,
                runner,
                Some("runner-key-value-1234"),
                RunnerJobResult {
                    success: false,
                    output: printed.to_string(),
                    structured_output: None,
                    exit_code: Some(1),
                    error_message: Some("hunter2 was refused".to_string()),
                },
                now,
            )
            .await?
    );
    let stored = engine
        .get_job(job_id)
        .and_then(|job| job.result)
        .ok_or("no result stored")?;
    // The whole value (trimmed) and each long word of a value of several
    // lines are hidden, as JSON writes them too; a value under four
    // characters and an address are not; the Runner's key the result was
    // sent with is hidden too.
    assert_eq!(
        stored.output,
        "password=[REDACTED] pin=123 \
         line=[REDACTED] \
         token=[REDACTED] \
         api=https://kubernetes.default.svc.cluster \
         key=[REDACTED] \
         json=[\"[REDACTED]\"]"
    );
    assert_eq!(
        stored.error_message.as_deref(),
        Some("[REDACTED] was refused")
    );
    Ok(())
}

#[test]
fn a_value_given_twice_is_hidden_once_and_wholly() -> TestResult {
    use ou_runbook::redact_secret_values;
    let secrets = ["hunter2".to_string(), " hunter2\n".to_string()];
    assert_eq!(
        redact_secret_values("a hunter2 b hunter2", &secrets),
        "a [REDACTED] b [REDACTED]"
    );
    assert_eq!(redact_secret_values("", &secrets), "");
    Ok(())
}

#[test]
fn a_secret_printed_as_json_is_hidden() {
    use ou_runbook::redact_secret_values;
    let key_file =
        "{\n  \"type\": \"account\",\n  \"key\": \"-----BEGIN KEY-----\\nmade up\\n\"\n}";
    let secrets = [
        PASSWORD.to_string(),
        format!("{key_file}\n"),
        KEY.to_string(),
    ];
    let printed = json!([PASSWORD, key_file, "db-1"]).to_string();
    let inside = json!([printed, KEY]).to_string();
    for (printed, shown) in [
        (
            format!("{key_file} {PASSWORD}"),
            "[REDACTED] [REDACTED]".to_string(),
        ),
        (printed, r#"["[REDACTED]","[REDACTED]","db-1"]"#.to_string()),
        (
            inside,
            r#"["[\"[REDACTED]\",\"[REDACTED]\",\"db-1\"]","[REDACTED]"]"#.to_string(),
        ),
    ] {
        assert_eq!(redact_secret_values(&printed, &secrets), shown);
    }
}

/// The Runner's side (Node's RunbookExecutor: redactJobResult, then
/// redactRunnerCredentialsFromResult): the secrets the job was handed, then
/// the Runner's own credentials, before the result leaves its host.
#[tokio::test]
async fn the_runner_hides_secrets_and_its_own_credentials_before_sending() -> TestResult {
    use ou_config::EnvSource;
    use ou_runbook::{ClaimedRunnerJob, RunnerConfig, RunnerStepExecutor};
    use std::collections::BTreeMap;

    let mut executor = RunnerStepExecutor::new(
        RunnerConfig::from_env(&EnvSource::new())?,
        "issued-runner-key-1",
    );
    executor.base_env_override = Some(BTreeMap::from([
        ("PATH".to_string(), "/usr/bin:/bin".to_string()),
        (
            "ONEUPTIME_RUNNER_KEY".to_string(),
            " started-key-123 ".to_string(),
        ),
        (
            "ONEUPTIME_INGESTION_KEY".to_string(),
            "ingest-key-1234".to_string(),
        ),
        // Shorter than eight characters: not one Node looks for.
        ("ONEUPTIME_SECRET".to_string(), "short".to_string()),
    ]));
    let job = ClaimedRunnerJob {
        job_id: Uuid::new_v4(),
        runbook_execution_id: None,
        origin: RunnerJobOrigin::Runbook,
        step_id: "print".to_string(),
        step_type: RunbookStepType::Bash,
        script: "echo pw=hunter2 pin=123 a=issued-runner-key-1 b=started-key-123 \
                 c=ingest-key-1234 d=short; echo '[\"pa\\\"ss\\\\word\"]'; \
                 echo hunter2 >&2; exit 3"
            .to_string(),
        payload: json!({}),
        credential: None,
        inputs: json!({}),
        trigger: None,
        timeout_in_ms: 10_000,
        lease_expires_at: None,
        secret_values: ["hunter2", "123", PASSWORD].map(str::to_string).into(),
    };
    let result = executor.execute(&job).await;
    assert!(
        result
            .output
            .contains("pw=[REDACTED] pin=123 a=[REDACTED] b=[REDACTED] c=[REDACTED] d=short"),
        "{result:?}"
    );
    assert!(result.output.contains("\n[\"[REDACTED]\"]\n"), "{result:?}");
    assert!(!result.output.contains("hunter2"), "{result:?}");
    assert!(
        result
            .error_message
            .as_deref()
            .is_some_and(|message| !message.contains("hunter2")),
        "{result:?}"
    );
    Ok(())
}

#[tokio::test]
async fn the_server_stores_a_nul_a_runner_reports_as_u_fffd() -> TestResult {
    // Node's RunnerJobService.toStorableText: a NUL (a rotated log, a
    // binary a script wrote) becomes U+FFFD in what is stored, for every
    // origin, before anything else reads the text.
    let (engine, _queue) = RunbookExecutionEngine::in_memory();
    let project_id = Uuid::new_v4();
    let runner = Uuid::new_v4();
    let job_id = held_bash_job(&engine, project_id, runner).await?;
    assert!(
        engine
            .submit_job_result(
                job_id,
                runner,
                None,
                RunnerJobResult {
                    success: false,
                    output: "log\u{0}line".to_string(),
                    structured_output: None,
                    exit_code: Some(1),
                    error_message: Some("bad\u{0}".to_string()),
                },
                Utc::now(),
            )
            .await?
    );
    let stored = engine
        .get_job(job_id)
        .and_then(|job| job.result)
        .ok_or("no result stored")?;
    assert_eq!(stored.output, "log\u{FFFD}line");
    assert_eq!(stored.error_message.as_deref(), Some("bad\u{FFFD}"));
    Ok(())
}

#[tokio::test]
async fn a_json_kubeconfig_token_and_service_account_private_key_are_hidden() -> TestResult {
    let token = "eyJhbGciOiJSUzI1NiIsImtpZCI6Im9uZXVwdGltZS10b2tlbi0xIn0";
    let ca_data = "LS0tLS1CRUdJTiBDRVJUSUZJQ0FURS0tLS0tCk1JSUM=";
    let kubeconfig_one_line = json!({
        "apiVersion": "v1",
        "kind": "Config",
        "clusters": [{
            "name": "prod",
            "cluster": {
                "server": "https://prod.example.com:6443",
                "certificate-authority-data": ca_data,
            }
        }],
        "users": [{
            "name": "ci",
            "user": { "token": token }
        }]
    })
    .to_string();
    assert!(!kubeconfig_one_line.contains('\n'));

    let key_line_1 = "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQCtestkeyline1";
    let key_line_2 = "m9a0mNbrSPx9J3iBK3H2bKqLe3xM6l4Ui7xD1wAAAJgAAAAAAAAAtestkeyline2";
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{key_line_1}\n{key_line_2}\n-----END PRIVATE KEY-----\n"
    );
    let key_id = "9f8e7d6c5b4a32109f8e7d6c5b4a32109f8e7d6c";
    let sa_value = json!({
        "type": "service_account",
        "project_id": "prod-123456",
        "private_key_id": key_id,
        "private_key": pem,
        "token_uri": "https://oauth2.googleapis.com/token",
    });
    let sa_pretty = serde_json::to_string_pretty(&sa_value)?;
    let sa_one_line = sa_value.to_string();

    // 1. Single-line JSON kubeconfig: token and CA data hidden, API server address and short words kept.
    let kubectl_out = format!(
        "token={token} ca={ca_data} server=https://prod.example.com:6443 kind=Config version=v1"
    );
    assert_eq!(
        redact_secret_values(&kubectl_out, std::slice::from_ref(&kubeconfig_one_line)),
        "token=[REDACTED] ca=[REDACTED] server=https://prod.example.com:6443 kind=Config version=v1"
    );

    // 2. Service account JSON (both pretty-printed and single-line): extracted private_key whole
    // and line by line are hidden, private_key_id hidden, token_uri and short words kept.
    for sa_secret in [&sa_pretty, &sa_one_line] {
        let lines_out = format!(
            "line1={key_line_1} line2={key_line_2} id={key_id} uri=https://oauth2.googleapis.com/token type=service_account"
        );
        assert_eq!(
            redact_secret_values(&lines_out, std::slice::from_ref(sa_secret)),
            "line1=[REDACTED] line2=[REDACTED] id=[REDACTED] uri=https://oauth2.googleapis.com/token type=service_account"
        );
        assert_eq!(
            redact_secret_values(&format!("pem:\n{pem}done"), std::slice::from_ref(sa_secret)),
            "pem:\n[REDACTED]\ndone"
        );
    }

    // 3. Server-side redaction on job result submission hides both too.
    let (engine, _queue) = RunbookExecutionEngine::in_memory();
    let project_id = Uuid::new_v4();
    let runner = Uuid::new_v4();
    let now = Utc::now();
    let job_id = held_bash_job(&engine, project_id, runner).await?;
    engine.set_job_resolved_secrets(job_id, vec![kubeconfig_one_line, sa_pretty]);
    assert!(
        engine
            .submit_job_result(
                job_id,
                runner,
                None,
                RunnerJobResult {
                    success: true,
                    output: format!(
                        "kubectl={token}\nkey={key_line_1}\nserver=https://prod.example.com:6443"
                    ),
                    structured_output: None,
                    exit_code: Some(0),
                    error_message: Some(format!("failed with {key_line_2}")),
                },
                now,
            )
            .await?
    );
    let stored = engine
        .get_job(job_id)
        .and_then(|job| job.result)
        .ok_or("no result stored")?;
    assert_eq!(
        stored.output,
        "kubectl=[REDACTED]\nkey=[REDACTED]\nserver=https://prod.example.com:6443"
    );
    assert_eq!(
        stored.error_message.as_deref(),
        Some("failed with [REDACTED]")
    );
    Ok(())
}
