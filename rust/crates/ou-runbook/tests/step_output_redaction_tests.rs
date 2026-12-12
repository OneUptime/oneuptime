//! What becomes of a secret runbook variable, and of the Runner's own key, in
//! a step's stored output: Node's `redactSecretValues`
//! (`packages/Common/Types/Runbook/SecretOutputRedaction.ts`), run by the
//! server before it stores a result (`RunnerJobService.submitResult`).

use chrono::Utc;
use ou_runbook::{
    Runbook, RunbookExecutionEngine, RunbookStep, RunbookStepType, RunbookTriggerType,
    RunnerJobOrigin, RunnerJobResult, StartRunbookRequest,
};
use serde_json::json;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A private key of several lines: each long line is a secret on its own.
const KEY: &str = "-----BEGIN KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASC\ntoken: \"eyJhbGciOiJSUzI1NiIsImtpZCI6Ik\"\nserver: https://kubernetes.default.svc.cluster\n-----END KEY-----";

#[tokio::test]
async fn the_server_stores_a_steps_output_with_its_secrets_hidden() -> TestResult {
    let (engine, _queue) = RunbookExecutionEngine::in_memory();
    let project_id = Uuid::new_v4();
    let runner = Uuid::new_v4();
    let now = Utc::now();
    engine.set_project_secret(project_id, "DB_PASSWORD", " hunter2 ");
    engine.set_project_secret(project_id, "PIN", "123");
    engine.set_project_secret(project_id, "KEY", KEY);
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
            step_type: RunbookStepType::Bash,
            script: "rotate {{variables.DB_PASSWORD}} {{variables.PIN}} {{variables.KEY}}"
                .to_string(),
            payload: json!({}),
            runner_id: Some(runner),
            resource_ai_agent_id: None,
            cluster_identifier: None,
            resource_identifier: None,
            external_mcp_server_id: None,
            secret_variable_names: vec![
                "DB_PASSWORD".to_string(),
                "PIN".to_string(),
                "KEY".to_string(),
            ],
            claim_timeout_ms: None,
            timeout_in_ms: 0,
            continue_on_error: false,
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
    let (job, _) = engine
        .claim_next_runner_job(
            runner,
            false,
            false,
            &[RunnerJobOrigin::Runbook],
            &[RunbookStepType::Bash],
            None,
            now,
        )
        .ok_or("no job handed")?;
    let printed = "password=hunter2 pin=123 \
         line=MIIEvQIBADANBgkqhkiG9w0BAQEFAASC \
         token=eyJhbGciOiJSUzI1NiIsImtpZCI6Ik \
         api=https://kubernetes.default.svc.cluster \
         key=runner-key-value-1234";
    assert!(
        engine
            .submit_job_result(
                job.job_id,
                runner,
                Some("runner-key-value-1234"),
                RunnerJobResult {
                    success: false,
                    output: printed.to_string(),
                    exit_code: Some(1),
                    error_message: Some("hunter2 was refused".to_string()),
                },
                now,
            )
            .await?
    );
    let stored = engine
        .get_job(job.job_id)
        .and_then(|job| job.result)
        .ok_or("no result stored")?;
    // The whole value (trimmed) and each long word of a value of several
    // lines are hidden; a value under four characters and an address are
    // not; the Runner's key the result was sent with is hidden too.
    assert_eq!(
        stored.output,
        "password=[REDACTED] pin=123 \
         line=[REDACTED] \
         token=[REDACTED] \
         api=https://kubernetes.default.svc.cluster \
         key=[REDACTED]"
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
