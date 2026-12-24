//! The engine's recovery sweeps: scheduled runbooks that are due, runs that
//! were never picked up, and Runners that went quiet.

use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_runbook::{
    InMemoryRunbookQueue, Runbook, RunbookExecutionEngine, RunbookExecutionStatus, RunbookStep,
    RunbookStepType, RunbookTriggerType, RunnerConnectionStatus, StartRunbookRequest,
};
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn manual_step() -> RunbookStep {
    RunbookStep {
        id: "confirm".to_string(),
        name: "Confirm the backup".to_string(),
        step_type: RunbookStepType::Manual.into(),
        script: String::new(),
        payload: json!({}),
        runner_id: None,
        secret_variable_names: Vec::new(),
        claim_timeout_ms: None,
        timeout_in_ms: 0,
        continue_on_error: false,
        order: None,
        require_approval_before_running: false,
        require_approval: false,
    }
}

fn scheduled(
    project_id: Uuid,
    next_run_at: Option<DateTime<Utc>>,
    interval_secs: Option<i64>,
) -> Runbook {
    Runbook {
        id: Uuid::new_v4(),
        project_id,
        name: "Nightly backup check".to_string(),
        is_enabled: true,
        is_webhook_enabled: false,
        webhook_secret_key: None,
        steps: vec![manual_step()],
        next_scheduled_run_at: next_run_at,
        schedule_interval_secs: interval_secs,
    }
}

fn next_run_of(engine: &RunbookExecutionEngine, runbook: &Runbook) -> Option<DateTime<Utc>> {
    engine
        .get_runbook(runbook.id)
        .and_then(|rb| rb.next_scheduled_run_at)
}

#[tokio::test]
async fn a_due_runbook_starts_once_and_is_scheduled_again() -> TestResult {
    let (engine, queue) = RunbookExecutionEngine::in_memory();
    let now = Utc::now();
    let project_id = Uuid::new_v4();
    let due = now - ChronoDuration::minutes(1);
    let hourly = scheduled(project_id, Some(due), Some(3_600));
    let once = scheduled(project_id, Some(due), None);
    let no_interval = scheduled(project_id, Some(due), Some(0));
    // Not due: disabled, without steps, unscheduled, or due later.
    let mut disabled = scheduled(project_id, Some(due), Some(60));
    disabled.is_enabled = false;
    let mut empty = scheduled(project_id, Some(due), Some(60));
    empty.steps.clear();
    let unscheduled = scheduled(project_id, None, Some(60));
    let later = scheduled(project_id, Some(now + ChronoDuration::minutes(5)), Some(60));
    for rb in [
        &hourly,
        &once,
        &no_interval,
        &disabled,
        &empty,
        &unscheduled,
        &later,
    ] {
        engine.upsert_runbook(rb.clone());
    }

    let summary = engine.sweep_start_scheduled_runs(now).await;
    assert_eq!(summary.affected_count, 3);
    for run_id in &summary.affected_ids {
        let run = engine.get_execution(*run_id).ok_or("run not kept")?;
        assert_eq!(run.trigger_type, Some(RunbookTriggerType::Schedule));
        // The time it was due, as JavaScript writes one.
        let scheduled_for = due.to_rfc3339_opts(SecondsFormat::Millis, true);
        assert_eq!(
            json!(run.trigger_details),
            json!({ "scheduledFor": scheduled_for })
        );
        assert_eq!(run.status, RunbookExecutionStatus::Scheduled);
    }
    assert_eq!(queue.snapshot().len(), 3);
    // The next run is an interval on; without one, there is none.
    assert_eq!(
        next_run_of(&engine, &hourly),
        Some(now + ChronoDuration::hours(1))
    );
    assert_eq!(next_run_of(&engine, &once), None);
    assert_eq!(next_run_of(&engine, &no_interval), None);
    assert_eq!(next_run_of(&engine, &disabled), Some(due));

    // Nothing is due any more.
    assert_eq!(
        engine.sweep_start_scheduled_runs(now).await.affected_count,
        0
    );
    Ok(())
}

#[tokio::test]
async fn a_due_runbook_that_could_not_start_stays_due() -> TestResult {
    let (engine, queue) = RunbookExecutionEngine::in_memory();
    let now = Utc::now();
    let due = now - ChronoDuration::minutes(1);
    let hourly = scheduled(Uuid::new_v4(), Some(due), Some(3_600));
    engine.upsert_runbook(hourly.clone());

    queue.fail_next_enqueue("queue unavailable");
    let summary = engine.sweep_start_scheduled_runs(now).await;
    assert_eq!(summary.affected_count, 0);
    assert_eq!(next_run_of(&engine, &hourly), Some(due));

    // The next sweep starts it.
    let summary = engine.sweep_start_scheduled_runs(now).await;
    assert_eq!(summary.affected_count, 1);
    assert_eq!(
        next_run_of(&engine, &hourly),
        Some(now + ChronoDuration::hours(1))
    );
    Ok(())
}

async fn scheduled_run(
    engine: &RunbookExecutionEngine,
    at: DateTime<Utc>,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let rb = scheduled(Uuid::new_v4(), None, None);
    engine.upsert_runbook(rb.clone());
    let run = engine
        .start_execution(
            StartRunbookRequest {
                runbook_id: rb.id,
                project_id: rb.project_id,
                trigger_type: RunbookTriggerType::Manual,
                trigger_details: None,
                inputs_body: None,
                raw_body_len: None,
                incident_id: None,
                alert_id: None,
                scheduled_maintenance_id: None,
                triggered_by_user_id: None,
            },
            at,
        )
        .await?;
    Ok(run.id)
}

fn is_queued(queue: &Arc<InMemoryRunbookQueue>, run_id: Uuid) -> bool {
    queue
        .snapshot()
        .iter()
        .any(|job| job.runbook_execution_id == run_id)
}

#[tokio::test]
async fn a_run_nobody_picked_up_is_queued_again() -> TestResult {
    let (engine, queue) = RunbookExecutionEngine::in_memory();
    let now = Utc::now();
    let lost = scheduled_run(&engine, now - ChronoDuration::minutes(6)).await?;
    let recent = scheduled_run(&engine, now - ChronoDuration::minutes(1)).await?;
    let started = scheduled_run(&engine, now - ChronoDuration::minutes(6)).await?;
    engine
        .run_execution(started, now - ChronoDuration::minutes(6))
        .await?;
    // What the starts queued is lost.
    queue.drain();

    // A queue that refuses it leaves it for the next sweep.
    queue.fail_next_enqueue("queue unavailable");
    let summary = engine.sweep_requeue_lost_scheduled_runs(now).await;
    assert_eq!(summary.affected_count, 0);
    assert!(!is_queued(&queue, lost));

    let summary = engine.sweep_requeue_lost_scheduled_runs(now).await;
    assert_eq!(summary.affected_ids, vec![lost]);
    assert!(is_queued(&queue, lost));
    assert!(!is_queued(&queue, recent));
    assert!(!is_queued(&queue, started));
    Ok(())
}

#[tokio::test]
async fn a_runner_that_went_quiet_is_disconnected() -> TestResult {
    let (engine, _queue) = RunbookExecutionEngine::in_memory();
    let now = Utc::now();
    let quiet = Uuid::new_v4();
    let still_alive = Uuid::new_v4();
    let alive = Uuid::new_v4();
    let gone = Uuid::new_v4();
    let long_ago = now - ChronoDuration::minutes(6);
    engine.record_runner_heartbeat(quiet, long_ago, RunnerConnectionStatus::Connected);
    engine.record_runner_heartbeat(
        still_alive,
        now - ChronoDuration::minutes(4),
        RunnerConnectionStatus::Connected,
    );
    engine.record_runner_heartbeat(
        alive,
        now - ChronoDuration::seconds(30),
        RunnerConnectionStatus::Connected,
    );
    engine.record_runner_heartbeat(gone, long_ago, RunnerConnectionStatus::Disconnected);

    let summary = engine.sweep_update_live_status(now);
    assert_eq!(summary.affected_ids, vec![quiet]);
    assert_eq!(
        engine.get_runner_status(quiet),
        Some(RunnerConnectionStatus::Disconnected)
    );
    assert_eq!(
        engine.get_runner_status(still_alive),
        Some(RunnerConnectionStatus::Connected)
    );
    assert_eq!(
        engine.get_runner_status(alive),
        Some(RunnerConnectionStatus::Connected)
    );
    assert_eq!(
        engine.get_runner_status(gone),
        Some(RunnerConnectionStatus::Disconnected)
    );
    Ok(())
}
