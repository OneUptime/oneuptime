//! What an operator may do to a runbook and its runs, and what is refused:
//! another project's runbook or run, a disabled runbook, a manual step the
//! run is not waiting on.

use crate::run_audit_tests::audit_log_of;
use chrono::{DateTime, Utc};
use ou_db_pg::InteractionProps;
use ou_runbook::engine::{
    get_runbook_step_wait, move_approvals_before_their_steps, EngineError, ManualStepAction,
    RunbookStepWait, APPROVAL_AFTER_LAST_STEP_TITLE,
};
use ou_runbook::{
    Runbook, RunbookExecution, RunbookExecutionEngine, RunbookExecutionStatus, RunbookStep,
    RunbookStepExecutionStatus, RunbookStepType, RunbookTriggerType, StartRunbookRequest,
};
use serde_json::json;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn manual_step(id: &str) -> RunbookStep {
    RunbookStep {
        id: id.to_string(),
        name: format!("Confirm {id}"),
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

fn runbook(project_id: Uuid, steps: Vec<RunbookStep>) -> Runbook {
    Runbook {
        id: Uuid::new_v4(),
        project_id,
        name: "Fail over the database".to_string(),
        is_enabled: true,
        is_webhook_enabled: true,
        webhook_secret_key: None,
        steps,
        next_scheduled_run_at: None,
        schedule_interval_secs: None,
    }
}

fn start_request(runbook: &Runbook, project_id: Uuid) -> StartRunbookRequest {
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
    }
}

/// A run of two manual steps, paused on the first.
async fn paused_run(
    engine: &RunbookExecutionEngine,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<RunbookExecution, Box<dyn std::error::Error>> {
    let rb = runbook(
        project_id,
        vec![manual_step("first"), manual_step("second")],
    );
    engine.upsert_runbook(rb.clone());
    let execution = engine
        .start_execution(start_request(&rb, project_id), now)
        .await?;
    let paused = engine.run_execution(execution.id, now).await?;
    assert_eq!(paused.status, RunbookExecutionStatus::WaitingForManualStep);
    Ok(paused)
}

#[tokio::test]
async fn another_projects_runbook_is_neither_run_nor_rekeyed() -> TestResult {
    let (engine, _queue) = RunbookExecutionEngine::in_memory();
    let now = Utc::now();
    let owner = Uuid::new_v4();
    let stranger = Uuid::new_v4();
    let rb = runbook(owner, vec![manual_step("first")]);
    engine.upsert_runbook(rb.clone());
    let audit = audit_log_of(&engine);

    let started = engine
        .start_execution(start_request(&rb, stranger), now)
        .await;
    assert!(matches!(started, Err(EngineError::ProjectMismatch)));
    let rekeyed = engine.set_webhook_secret(rb.id, stranger, "stolen".to_string());
    assert!(matches!(rekeyed, Err(EngineError::ProjectMismatch)));
    assert_eq!(
        engine.get_runbook(rb.id).and_then(|r| r.webhook_secret_key),
        None
    );
    assert!(audit.events().is_empty());

    // The owner may rotate it.
    let key = engine.set_webhook_secret(rb.id, owner, "fresh".to_string())?;
    assert_eq!(key, "fresh");
    Ok(())
}

#[tokio::test]
async fn a_disabled_runbook_does_not_start() -> TestResult {
    let (engine, queue) = RunbookExecutionEngine::in_memory();
    let project_id = Uuid::new_v4();
    let mut rb = runbook(project_id, vec![manual_step("first")]);
    rb.is_enabled = false;
    engine.upsert_runbook(rb.clone());
    let started = engine
        .start_execution(start_request(&rb, project_id), Utc::now())
        .await;
    assert!(matches!(started, Err(EngineError::RunbookDisabled)));
    assert!(queue.snapshot().is_empty());
    Ok(())
}

#[tokio::test]
async fn another_projects_run_is_neither_cancelled_nor_stepped() -> TestResult {
    let (engine, _queue) = RunbookExecutionEngine::in_memory();
    let now = Utc::now();
    let owner = Uuid::new_v4();
    let stranger = Uuid::new_v4();
    let paused = paused_run(&engine, owner, now).await?;

    let nobody = InteractionProps::root();
    let cancelled = engine
        .cancel_execution(paused.id, stranger, &nobody, now)
        .await;
    assert!(matches!(cancelled, Err(EngineError::ProjectMismatch)));
    let stepped = engine
        .complete_or_skip_manual_step(
            paused.id,
            stranger,
            "first",
            ManualStepAction::Complete,
            None,
            &nobody,
            None,
            now,
        )
        .await;
    assert!(matches!(stepped, Err(EngineError::ProjectMismatch)));
    let unchanged = engine.get_execution(paused.id).ok_or("run gone")?;
    assert_eq!(unchanged.version, paused.version);
    assert_eq!(
        unchanged.status,
        RunbookExecutionStatus::WaitingForManualStep
    );
    Ok(())
}

#[tokio::test]
async fn only_the_step_the_run_waits_on_can_be_completed() -> TestResult {
    let (engine, _queue) = RunbookExecutionEngine::in_memory();
    let now = Utc::now();
    let project_id = Uuid::new_v4();
    let paused = paused_run(&engine, project_id, now).await?;
    let nobody = InteractionProps::root();
    let act = |step_id: &'static str, expected_version: Option<u64>| {
        engine.complete_or_skip_manual_step(
            paused.id,
            project_id,
            step_id,
            ManualStepAction::Complete,
            expected_version,
            &nobody,
            Some("checked the replica".to_string()),
            now,
        )
    };

    let refused = |why: &str| Err(EngineError::Conflict(why.to_string()));
    // A step the run has not reached yet.
    let why = "Step \"Confirm second\" has not been reached yet. Only the step the execution is waiting on can be completed. This execution is waiting on \"Confirm first\".";
    assert_eq!(act("second", None).await.map(|run| run.id), refused(why));
    // The step it waits on, at a version the run has moved past.
    let stale = act("first", Some(paused.version + 1)).await;
    assert!(
        matches!(&stale, Err(EngineError::Conflict(reason)) if reason == "This execution changed while your request was being handled, so nothing was updated. Someone may have just acted on it: refresh and try again."),
        "{stale:?}"
    );
    // The step it waits on, at the version the operator saw.
    let resumed = act("first", Some(paused.version)).await?;
    assert_eq!(
        resumed.step_executions[0].status,
        RunbookStepExecutionStatus::Completed
    );
    assert_eq!(
        resumed.step_executions[0].note.as_deref(),
        Some("checked the replica")
    );
    // Once it resumed, the run waits on nothing until it pauses again.
    let why = "Step \"Confirm second\" has not been reached yet. Only the step the execution is waiting on can be completed. This execution is not waiting on a step right now.";
    assert_eq!(act("second", None).await.map(|run| run.id), refused(why));

    // A run that ended is not stepped.
    engine
        .cancel_execution(paused.id, project_id, &nobody, now)
        .await?;
    let why = "Cannot update step on a Cancelled execution";
    assert_eq!(act("second", None).await.map(|run| run.id), refused(why));
    Ok(())
}

fn auto_step(id: &str, order: Option<i64>) -> RunbookStep {
    RunbookStep {
        id: id.to_string(),
        name: format!("Auto {id}"),
        step_type: RunbookStepType::Bash.into(),
        script: String::new(),
        payload: json!({}),
        runner_id: None,
        secret_variable_names: Vec::new(),
        claim_timeout_ms: None,
        timeout_in_ms: 0,
        continue_on_error: false,
        order,
        require_approval_before_running: false,
        require_approval: false,
    }
}

#[test]
fn move_approvals_before_their_steps_rewrites_legacy_post_step_flags() {
    let mut s1 = auto_step("step-1", Some(1));
    s1.require_approval = true;
    let mut s2 = auto_step("step-2", Some(2));
    s2.require_approval = true;
    let moved = move_approvals_before_their_steps(&[s1, s2]);
    assert_eq!(moved.len(), 3);
    assert!(!moved[0].require_approval);
    assert!(!moved[0].require_approval_before_running);
    assert!(!moved[1].require_approval);
    assert!(moved[1].require_approval_before_running);
    assert_eq!(moved[2].id, "step-2-approval");
    assert_eq!(moved[2].step_type, RunbookStepType::Manual);
    assert_eq!(moved[2].name, APPROVAL_AFTER_LAST_STEP_TITLE);
}

#[tokio::test]
async fn pre_step_approval_pauses_before_running_and_allows_skipping_later_auto_steps() -> TestResult
{
    let (engine, queue) = RunbookExecutionEngine::in_memory();
    let now = Utc::now();
    let project_id = Uuid::new_v4();
    let approver = Uuid::new_v4();
    let by_approver = InteractionProps::root_for_person(approver);

    let s1 = auto_step("s1", Some(1));
    let mut s2 = auto_step("s2", Some(2));
    s2.require_approval_before_running = true;
    let s3 = auto_step("s3", Some(3));
    let rb = runbook(project_id, vec![s3, s1, s2]);
    engine.upsert_runbook(rb.clone());

    let started = engine
        .start_execution(start_request(&rb, project_id), now)
        .await?;
    // Steps are ordered by `order`: s1 -> s2 -> s3.
    let ids: Vec<&str> = started
        .step_executions
        .iter()
        .map(|s| s.step.id.as_str())
        .collect();
    assert_eq!(ids, vec!["s1", "s2", "s3"]);

    // s1 runs (no-op empty bash), then execution pauses BEFORE s2 for ApprovalToRun.
    let paused = engine.run_execution(started.id, now).await?;
    assert_eq!(paused.status, RunbookExecutionStatus::WaitingForManualStep);
    assert_eq!(
        paused.step_executions[0].status,
        RunbookStepExecutionStatus::Completed
    );
    assert_eq!(
        paused.step_executions[1].status,
        RunbookStepExecutionStatus::WaitingForManualStep
    );
    assert_eq!(
        get_runbook_step_wait(&paused.step_executions[1]),
        Some(RunbookStepWait::ApprovalToRun)
    );

    // Operator can skip future automated non-approval step s3 while paused, without resuming.
    queue.drain();
    let after_skip = engine
        .complete_or_skip_manual_step(
            paused.id,
            project_id,
            "s3",
            ManualStepAction::Skip,
            Some(paused.version),
            &by_approver,
            Some("not needed".to_string()),
            now,
        )
        .await?;
    assert_eq!(
        after_skip.status,
        RunbookExecutionStatus::WaitingForManualStep
    );
    assert_eq!(
        after_skip.step_executions[2].status,
        RunbookStepExecutionStatus::Skipped
    );
    assert_eq!(
        after_skip.step_executions[2].completed_by_user_id,
        Some(approver)
    );
    assert!(queue.snapshot().is_empty());

    // Approving s2 resets s2 to Pending with approved_at / approved_by_user_id and enqueues resume.
    let approved = engine
        .complete_or_skip_manual_step(
            paused.id,
            project_id,
            "s2",
            ManualStepAction::Complete,
            Some(after_skip.version),
            &by_approver,
            Some("approved".to_string()),
            now,
        )
        .await?;
    assert_eq!(approved.status, RunbookExecutionStatus::Scheduled);
    assert_eq!(
        approved.step_executions[1].status,
        RunbookStepExecutionStatus::Pending
    );
    assert_eq!(approved.step_executions[1].approved_at, Some(now));
    assert_eq!(
        approved.step_executions[1].approved_by_user_id,
        Some(approver)
    );
    assert_eq!(queue.snapshot().len(), 1);

    // Resumed execution runs s2, walks past skipped s3, and completes!
    let done = engine.run_execution(paused.id, now).await?;
    assert_eq!(done.status, RunbookExecutionStatus::Completed);
    assert_eq!(
        done.step_executions[1].status,
        RunbookStepExecutionStatus::Completed
    );
    assert_eq!(
        done.step_executions[2].status,
        RunbookStepExecutionStatus::Skipped
    );
    Ok(())
}
