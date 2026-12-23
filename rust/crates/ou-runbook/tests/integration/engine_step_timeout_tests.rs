//! How long a runbook step may run, as Node resolves it
//! (`packages/Common/Types/Runbook/RunbookStepTimeout.ts`,
//! `packages/Common/Types/Runner/GlobalRunnerWork.ts`).

use axum::{routing::get, Router};
use chrono::{Duration as ChronoDuration, Utc};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_runbook::{
    DefaultWorkerStepExecutor, InMemoryRunbookQueue, Runbook, RunbookExecutionEngine,
    RunbookExecutionStatus, RunbookStep, RunbookStepType, RunbookTriggerType, RunnerJob,
    RunnerJobStatus, StartRunbookRequest,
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

/// Regression test for `A4-T6-10`:
/// 1. `stuck_after` preserves the step's full claim+execution+grace window across Unclaimed and
///    Held check-back ticks (never clobbering to `now + 10m` or pushing forward indefinitely).
/// 2. `look_at_step_job` enforces BOTH overall execution timeout (`claimed_at + timeout_in_ms`,
///    even while a hung Runner keeps heartbeating) and lease expiry (`now > lease_expires_at`).
#[tokio::test]
async fn step_stuck_after_is_preserved_and_overall_and_lease_timeouts_are_enforced() -> TestResult {
    let (engine, _queue) = RunbookExecutionEngine::in_memory();
    let project_id = Uuid::new_v4();
    let runner_id = Uuid::new_v4();
    let runbook_id = Uuid::new_v4();

    // Part A & B: 20m claim timeout + 1m execution timeout -> stuck_after = t0 + 26m (20+1+5).
    let mut long_claim = step(RunbookStepType::Bash, 60_000);
    long_claim.runner_id = Some(runner_id);
    long_claim.claim_timeout_ms = Some(20 * 60 * 1_000);

    engine.upsert_runbook(Runbook {
        id: runbook_id,
        project_id,
        name: "StuckAfter and Overall Timeout".to_owned(),
        is_enabled: true,
        is_webhook_enabled: false,
        webhook_secret_key: None,
        steps: vec![long_claim],
        next_scheduled_run_at: None,
        schedule_interval_secs: None,
    });

    let t0 = Utc::now();
    let exec = engine
        .start_execution(start_request(runbook_id, project_id), t0)
        .await?;
    let parked = engine.run_execution(exec.id, t0).await?;
    assert_eq!(parked.status, RunbookExecutionStatus::WaitingOnRunner);
    let expected_stuck_after = t0 + ChronoDuration::minutes(26);
    assert_eq!(parked.stuck_after, Some(expected_stuck_after));

    // Unclaimed check-back at t0 + 1m: must preserve `t0 + 26m` (NOT overwrite to `t0 + 11m`).
    let t_unclaimed = t0 + ChronoDuration::minutes(1);
    let still_waiting = engine.run_execution(exec.id, t_unclaimed).await?;
    assert_eq!(
        still_waiting.status,
        RunbookExecutionStatus::WaitingOnRunner
    );
    assert_eq!(
        still_waiting.stuck_after,
        Some(expected_stuck_after),
        "Unclaimed tick must preserve step stuck_after deadline"
    );

    // Stuck-execution sweeper at t0 + 12m must NOT kill a 20m claim wait!
    let sweep = engine.sweep_timeout_stuck_executions(t0 + ChronoDuration::minutes(12));
    assert_eq!(sweep.affected_count, 0);

    // Runner claims the job at t0 + 2m with 60s execution timeout, and keeps heartbeating!
    let t_claim = t0 + ChronoDuration::minutes(2);
    let (claimed, _) = engine
        .claim_next_runner_job(
            runner_id,
            false,
            false,
            &[ou_runbook::RunnerJobOrigin::Runbook],
            &[RunbookStepType::Bash],
            None,
            t_claim,
        )
        .ok_or("runner must claim job")?;
    let t_hb1 = t_claim + ChronoDuration::seconds(20);
    engine.heartbeat_job(claimed.job_id, runner_id, t_hb1)?;

    // Held check-back at t_claim + 30s: still running, AND `stuck_after` must NOT drift forward!
    let held = engine
        .run_execution(exec.id, t_claim + ChronoDuration::seconds(30))
        .await?;
    assert_eq!(held.status, RunbookExecutionStatus::WaitingOnRunner);
    assert_eq!(
        held.stuck_after,
        Some(expected_stuck_after),
        "Held tick must not push stuck_after forward indefinitely"
    );

    // Runner keeps heartbeating regularly (at +45s and +65s) past its 60s execution timeout, so
    // its lease is always fresh (`t_claim + 95s`), yet overall execution timeout (`t_claim + 60s`)
    // elapsed!
    engine.heartbeat_job(
        claimed.job_id,
        runner_id,
        t_claim + ChronoDuration::seconds(45),
    )?;
    let t_past_overall = t_claim + ChronoDuration::seconds(65);
    engine.heartbeat_job(claimed.job_id, runner_id, t_past_overall)?;
    let timed_out = engine.run_execution(exec.id, t_past_overall).await?;
    assert_eq!(timed_out.status, RunbookExecutionStatus::Failed);
    let job_after = engine.get_job(claimed.job_id).ok_or("job must exist")?;
    assert_eq!(job_after.status, RunnerJobStatus::TimedOut);
    assert!(
        timed_out.step_executions[0]
            .error_message
            .as_deref()
            .unwrap_or_default()
            .contains("ran longer than the allowed execution window"),
        "expected overall execution timeout message, got: {:?}",
        timed_out.step_executions[0].error_message
    );

    // Part C: Runner claims a job with a long 10m execution timeout, then goes silent past its 30s lease.
    let rb2_id = Uuid::new_v4();
    let mut long_exec = step(RunbookStepType::Bash, 600_000);
    long_exec.runner_id = Some(runner_id);
    engine.upsert_runbook(Runbook {
        id: rb2_id,
        project_id,
        name: "Lease Timeout".to_owned(),
        is_enabled: true,
        is_webhook_enabled: false,
        webhook_secret_key: None,
        steps: vec![long_exec],
        next_scheduled_run_at: None,
        schedule_interval_secs: None,
    });
    let exec2 = engine
        .start_execution(start_request(rb2_id, project_id), t0)
        .await?;
    let _ = engine.run_execution(exec2.id, t0).await?;
    let (claimed2, _) = engine
        .claim_next_runner_job(
            runner_id,
            false,
            false,
            &[ou_runbook::RunnerJobOrigin::Runbook],
            &[RunbookStepType::Bash],
            None,
            t0 + ChronoDuration::seconds(1),
        )
        .ok_or("runner must claim second job")?;
    // At t0 + 45s (past 30s lease, well before 10m execution timeout): look_at_step_job times it out.
    let lease_expired = engine
        .run_execution(exec2.id, t0 + ChronoDuration::seconds(45))
        .await?;
    assert_eq!(lease_expired.status, RunbookExecutionStatus::Failed);
    let job2_after = engine.get_job(claimed2.job_id).ok_or("job2 must exist")?;
    assert_eq!(job2_after.status, RunnerJobStatus::TimedOut);
    assert!(
        lease_expired.step_executions[0]
            .error_message
            .as_deref()
            .unwrap_or_default()
            .contains("stopped responding"),
        "expected lease-expired timeout message, got: {:?}",
        lease_expired.step_executions[0].error_message
    );
    Ok(())
}
