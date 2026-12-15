//! How long a runbook step may run, as Node resolves it
//! (`packages/Common/Types/Runbook/RunbookStepTimeout.ts`,
//! `packages/Common/Types/Runner/GlobalRunnerWork.ts`).

use axum::{routing::get, Router};
use chrono::Utc;
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_runbook::{
    DefaultWorkerStepExecutor, InMemoryRunbookQueue, Runbook, RunbookExecutionEngine,
    RunbookExecutionStatus, RunbookStep, RunbookStepType, RunbookTriggerType, RunnerJob,
    StartRunbookRequest,
};
use serde_json::json;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn step(step_type: RunbookStepType, timeout_in_ms: u64) -> RunbookStep {
    RunbookStep {
        id: "s1".to_string(),
        name: "Step one".to_string(),
        step_type,
        script: "echo hi".to_string(),
        payload: json!({}),
        runner_id: Some(Uuid::new_v4()),
        resource_ai_agent_id: None,
        cluster_identifier: None,
        resource_identifier: None,
        external_mcp_server_id: None,
        secret_variable_names: Vec::new(),
        claim_timeout_ms: None,
        timeout_in_ms,
        continue_on_error: false,
        order: None,
        require_approval_before_running: false,
        require_approval: false,
    }
}

fn start_request(runbook_id: Uuid, project_id: Uuid) -> StartRunbookRequest {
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
    }
}

/// Runs a one-step runbook until the step waits on its Runner, and returns
/// the job the step sent.
async fn job_sent_for(
    engine: &RunbookExecutionEngine,
    step: RunbookStep,
) -> Result<RunnerJob, Box<dyn std::error::Error>> {
    let project_id = Uuid::new_v4();
    let runbook_id = Uuid::new_v4();
    engine.upsert_runbook(Runbook {
        id: runbook_id,
        project_id,
        name: "Timeouts".to_string(),
        is_enabled: true,
        is_webhook_enabled: false,
        webhook_secret_key: None,
        steps: vec![step],
        next_scheduled_run_at: None,
        schedule_interval_secs: None,
    });
    let now = Utc::now();
    let execution = engine
        .start_execution(start_request(runbook_id, project_id), now)
        .await?;
    let parked = engine.run_execution(execution.id, now).await?;
    assert_eq!(parked.status, RunbookExecutionStatus::WaitingOnRunner);
    let job_id = parked.step_executions[0]
        .runner_job_id
        .ok_or("the step sent no job")?;
    Ok(engine.get_job(job_id).ok_or("the job is missing")?)
}

#[test]
fn a_step_that_names_no_timeout_gets_thirty_seconds() -> TestResult {
    // DEFAULT_STEP_EXECUTION_TIMEOUT_IN_MS = 30 * 1000.
    let step: RunbookStep = serde_json::from_value(json!({
        "id": "s1",
        "name": "Restart the API",
        "stepType": "Bash",
    }))?;
    assert_eq!(step.timeout_in_ms, 30_000);
    assert_eq!(ou_runbook::engine::DEFAULT_STEP_TIMEOUT_MS, 30_000);
    Ok(())
}

#[tokio::test]
async fn a_runner_runs_a_step_within_nodes_bounds() -> TestResult {
    let (engine, _queue) = RunbookExecutionEngine::in_memory();

    // Zero is not a timeout: the default applies.
    let job = job_sent_for(&engine, step(RunbookStepType::Bash, 0)).await?;
    assert_eq!(job.timeout_in_ms, 30_000);
    // Below a second is held to a second, above an hour to an hour.
    let job = job_sent_for(&engine, step(RunbookStepType::Bash, 500)).await?;
    assert_eq!(job.timeout_in_ms, 1_000);
    let job = job_sent_for(&engine, step(RunbookStepType::Bash, 36_000_000)).await?;
    assert_eq!(job.timeout_in_ms, 3_600_000);
    let job = job_sent_for(&engine, step(RunbookStepType::Bash, 45_000)).await?;
    assert_eq!(job.timeout_in_ms, 45_000);

    // A global Runner runs a step for five minutes at most.
    let mut global = step(RunbookStepType::JavaScript, 600_000);
    global.runner_id = None;
    let job = job_sent_for(&engine, global).await?;
    assert_eq!(job.timeout_in_ms, 300_000);
    let mut global = step(RunbookStepType::JavaScript, 0);
    global.runner_id = None;
    let job = job_sent_for(&engine, global).await?;
    assert_eq!(job.timeout_in_ms, 30_000);
    // One of the project's own Runners is not held to it.
    let job = job_sent_for(&engine, step(RunbookStepType::JavaScript, 600_000)).await?;
    assert_eq!(job.timeout_in_ms, 600_000);
    Ok(())
}

#[tokio::test]
async fn an_http_step_with_no_usable_timeout_waits_thirty_seconds() -> TestResult {
    // The server answers after a second and a half: within the default
    // thirty seconds, which is what a timeout of zero means.
    let slow = Router::new().route(
        "/slow",
        get(|| async {
            tokio::time::sleep(Duration::from_millis(1_500)).await;
            "late but fine"
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, slow).await;
    });

    let worker = Arc::new(DefaultWorkerStepExecutor {
        ssrf_policy: SsrfPolicy {
            allowlist: vec![AllowlistEntry::ExactHost("slow.test".to_string())],
            ..SsrfPolicy::default()
        },
        fixed_ips: Some(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
    });
    let engine = RunbookExecutionEngine::new(Arc::new(InMemoryRunbookQueue::new()), worker);
    let mut http = step(RunbookStepType::HttpRequest, 0);
    http.runner_id = None;
    http.payload = json!({ "url": format!("http://slow.test:{port}/slow") });
    let project_id = Uuid::new_v4();
    let runbook_id = Uuid::new_v4();
    engine.upsert_runbook(Runbook {
        id: runbook_id,
        project_id,
        name: "Slow HTTP".to_string(),
        is_enabled: true,
        is_webhook_enabled: false,
        webhook_secret_key: None,
        steps: vec![http],
        next_scheduled_run_at: None,
        schedule_interval_secs: None,
    });
    let now = Utc::now();
    let execution = engine
        .start_execution(start_request(runbook_id, project_id), now)
        .await?;
    let done = engine.run_execution(execution.id, now).await?;
    server.abort();
    assert_eq!(
        done.status,
        RunbookExecutionStatus::Completed,
        "{:?}",
        done.step_executions[0].error_message
    );
    Ok(())
}
