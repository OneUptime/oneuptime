//! A runbook execution's loop against Node's `RunRunbook.runExecution`
//! (`packages/App/FeatureSet/Runbook/Services/RunRunbook.ts`) and the step
//! results it records (`StepExecutors.ts`).

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_pg::InteractionProps;
use ou_runbook::engine::WorkerStepExecutor;
use ou_runbook::{
    InMemoryRunbookQueue, Runbook, RunbookExecution, RunbookExecutionEngine,
    RunbookExecutionStatus, RunbookStep, RunbookStepExecutionStatus, RunbookStepType,
    RunbookTriggerType, RunnerJob, RunnerJobOrigin, RunnerJobResult, StartRunbookRequest,
};
use ou_runtime::faults::ENDED_ON_OWN_FAULT;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use tokio::sync::Notify;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Harness {
    engine: RunbookExecutionEngine,
    queue: Arc<InMemoryRunbookQueue>,
    project_id: Uuid,
    runner_id: Uuid,
    now: DateTime<Utc>,
}

fn harness() -> Harness {
    let (engine, queue) = RunbookExecutionEngine::in_memory();
    harness_of(engine, queue)
}

/// A harness whose worker runs HTTP and AI steps with `worker`.
fn harness_with(worker: Arc<dyn WorkerStepExecutor>) -> Harness {
    let queue = Arc::new(InMemoryRunbookQueue::new());
    harness_of(RunbookExecutionEngine::new(queue.clone(), worker), queue)
}

fn harness_of(engine: RunbookExecutionEngine, queue: Arc<InMemoryRunbookQueue>) -> Harness {
    Harness {
        engine,
        queue,
        project_id: Uuid::new_v4(),
        runner_id: Uuid::new_v4(),
        now: Utc::now(),
    }
}

fn step(id: &str, name: &str, step_type: RunbookStepType) -> RunbookStep {
    RunbookStep {
        id: id.to_string(),
        name: name.to_string(),
        step_type: step_type.into(),
        script: "echo working".to_string(),
        payload: json!({}),
        runner_id: None,
        claim_timeout_ms: Some(5_000),
        timeout_in_ms: 10_000,
        continue_on_error: false,
        order: None,
        require_approval_before_running: false,
        require_approval: false,
    }
}

impl Harness {
    /// A step the project's Runner runs.
    fn runner_step(&self, id: &str, name: &str) -> RunbookStep {
        let mut step = step(id, name, RunbookStepType::Bash);
        step.runner_id = Some(self.runner_id);
        step
    }

    async fn start(
        &self,
        steps: Vec<RunbookStep>,
    ) -> Result<RunbookExecution, Box<dyn std::error::Error>> {
        let runbook_id = Uuid::new_v4();
        self.engine.upsert_runbook(Runbook {
            id: runbook_id,
            project_id: self.project_id,
            name: "Recover the API".to_string(),
            is_enabled: true,
            is_webhook_enabled: false,
            webhook_secret_key: None,
            steps,
            next_scheduled_run_at: None,
            schedule_interval_secs: None,
        });
        Ok(self
            .engine
            .start_execution(
                StartRunbookRequest {
                    runbook_id,
                    project_id: self.project_id,
                    trigger_type: RunbookTriggerType::Manual,
                    trigger_details: None,
                    inputs_body: None,
                    raw_body_len: None,
                    incident_id: None,
                    alert_id: None,
                    scheduled_maintenance_id: None,
                    triggered_by_user_id: None,
                },
                self.now,
            )
            .await?)
    }

    async fn run(
        &self,
        execution: &RunbookExecution,
    ) -> Result<RunbookExecution, Box<dyn std::error::Error>> {
        Ok(self.engine.run_execution(execution.id, self.now).await?)
    }

    /// The project's Runner takes its next job.
    fn claim(&self) -> Result<RunnerJob, Box<dyn std::error::Error>> {
        Ok(self
            .engine
            .claim_next_runner_job(
                self.runner_id,
                false,
                &[RunnerJobOrigin::Runbook],
                &[RunbookStepType::Bash, RunbookStepType::McpProxy],
                self.now,
            )
            .ok_or("no job to claim")?)
    }

    async fn report(
        &self,
        job: &RunnerJob,
        result: RunnerJobResult,
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert!(
            self.engine
                .submit_job_result(job.job_id, self.runner_id, None, result, self.now)
                .await?
        );
        Ok(())
    }

    /// Runs `step` until its Runner reports `result`, and returns the run.
    async fn run_reported(
        &self,
        steps: Vec<RunbookStep>,
        result: RunnerJobResult,
    ) -> Result<RunbookExecution, Box<dyn std::error::Error>> {
        let execution = self.start(steps).await?;
        let parked = self.run(&execution).await?;
        assert_eq!(parked.status, RunbookExecutionStatus::WaitingOnRunner);
        let job = self.claim()?;
        self.report(&job, result).await?;
        self.run(&execution).await
    }
}

fn success(output: &str) -> RunnerJobResult {
    RunnerJobResult {
        success: true,
        output: output.to_string(),
        structured_output: None,
        exit_code: Some(0),
        error_message: None,
    }
}

fn failure(error_message: Option<&str>, exit_code: Option<i32>) -> RunnerJobResult {
    RunnerJobResult {
        success: false,
        output: "partial output".to_string(),
        structured_output: None,
        exit_code,
        error_message: error_message.map(str::to_string),
    }
}

#[tokio::test]
async fn a_failed_run_says_which_step_failed_and_why() -> TestResult {
    let h = harness();
    // A step OneUptime runs itself.
    let mut http = step("http", "Call the API", RunbookStepType::HttpRequest);
    http.payload = json!({});
    let failed = h.run(&h.start(vec![http]).await?).await?;
    assert_eq!(failed.status, RunbookExecutionStatus::Failed);
    assert_eq!(
        failed.status_message.as_deref(),
        Some("Step \"Call the API\" failed: Runbook HTTP step URL is required.")
    );
    assert_eq!(
        failed.step_executions[0].error_message.as_deref(),
        Some("Runbook HTTP step URL is required.")
    );

    // A step a Runner runs.
    let failed = h
        .run_reported(
            vec![h.runner_step("restart", "Restart the API")],
            failure(Some("disk full"), Some(1)),
        )
        .await?;
    assert_eq!(failed.status, RunbookExecutionStatus::Failed);
    assert_eq!(
        failed.status_message.as_deref(),
        Some("Step \"Restart the API\" failed: disk full")
    );
    assert_eq!(
        failed.step_executions[0].output.as_deref(),
        Some("partial output")
    );
    assert_eq!(failed.step_executions[0].exit_code, Some(1));
    Ok(())
}

#[tokio::test]
async fn a_failure_reason_is_held_to_what_its_column_takes() -> TestResult {
    let h = harness();
    // 500 UTF-16 units, as Node's truncateLongText holds it: an emoji the
    // cut would split in two is left out whole.
    let prefix = "Step \"Restart the API\" failed: ";
    let filler = "e".repeat(499 - prefix.len());
    let error = format!("{filler}\u{1F600}and more after the limit");
    let failed = h
        .run_reported(
            vec![h.runner_step("restart", "Restart the API")],
            failure(Some(&error), None),
        )
        .await?;
    let reason = failed.status_message.ok_or("no failure reason")?;
    assert_eq!(reason, format!("{prefix}{filler}"));
    assert_eq!(reason.encode_utf16().count(), 499);
    // The step keeps the whole error.
    assert_eq!(
        failed.step_executions[0].error_message.as_deref(),
        Some(error.as_str())
    );
    Ok(())
}

#[tokio::test]
async fn a_step_allowed_to_fail_lets_the_run_go_on() -> TestResult {
    let h = harness();
    let mut first = h.runner_step("first", "Try the cache");
    first.continue_on_error = true;
    let execution = h
        .start(vec![
            first,
            step("http", "Call the API", RunbookStepType::HttpRequest),
        ])
        .await?;
    h.run(&execution).await?;
    let job = h.claim()?;
    h.report(&job, failure(Some("cache down"), Some(3))).await?;
    let done = h.run(&execution).await?;
    // The run fails on the second step, and says so: the first one was
    // allowed to fail.
    assert_eq!(done.status, RunbookExecutionStatus::Failed);
    assert_eq!(
        done.step_executions[0].status,
        RunbookStepExecutionStatus::Failed
    );
    assert_eq!(
        done.status_message.as_deref(),
        Some("Step \"Call the API\" failed: Runbook HTTP step URL is required.")
    );
    Ok(())
}

/// A worker whose HTTP step ends on an error in its own code.
#[derive(Debug)]
struct FaultyWorker;

#[async_trait::async_trait]
impl WorkerStepExecutor for FaultyWorker {
    async fn execute_http_step(&self, _step: &RunbookStep) -> RunnerJobResult {
        std::panic::resume_unwind(Box::new("index out of bounds"))
    }

    async fn execute_ai_step(
        &self,
        _step: &RunbookStep,
        _inputs: &Map<String, Value>,
    ) -> RunnerJobResult {
        success("asked")
    }
}

#[tokio::test]
async fn a_step_that_ends_on_an_error_of_the_servers_own_fails_as_a_step_does() -> TestResult {
    let h = harness_with(Arc::new(FaultyWorker));
    let mut call = step("http", "Call the API", RunbookStepType::HttpRequest);
    let ask = step("ask", "Ask", RunbookStepType::Ai);
    let failed = h
        .run(&h.start(vec![call.clone(), ask.clone()]).await?)
        .await?;
    assert_eq!(failed.status, RunbookExecutionStatus::Failed);
    let why = format!("Step \"Call the API\" failed: {ENDED_ON_OWN_FAULT}");
    assert_eq!(failed.status_message, Some(why));

    call.continue_on_error = true;
    let went_on = h.run(&h.start(vec![call, ask]).await?).await?;
    assert_eq!(went_on.status, RunbookExecutionStatus::Completed);
    let [call, ask] = went_on.step_executions.as_slice() else {
        return Err("two steps".into());
    };
    assert_eq!(call.status, RunbookStepExecutionStatus::Failed);
    assert_eq!(call.error_message.as_deref(), Some(ENDED_ON_OWN_FAULT));
    assert_eq!(ask.status, RunbookStepExecutionStatus::Completed);
    Ok(())
}

#[tokio::test]
async fn a_run_that_looks_again_within_the_claim_window_keeps_waiting() -> TestResult {
    let h = harness();
    let execution = h
        .start(vec![h.runner_step("restart", "Restart the API")])
        .await?;
    let parked = h.run(&execution).await?;
    let first_job = parked.step_executions[0]
        .runner_job_id
        .ok_or("no job sent")?;
    // Coming back while the job waits leaves it as it is.
    let again = h.run(&execution).await?;
    assert_eq!(again.step_executions[0].runner_job_id, Some(first_job));
    assert_eq!(again.status, RunbookExecutionStatus::WaitingOnRunner);
    Ok(())
}

#[tokio::test]
async fn a_step_paused_for_a_person_keeps_its_start_when_looked_at_again() -> TestResult {
    let h = harness();
    let execution = h
        .start(vec![step(
            "approve",
            "Approve the restart",
            RunbookStepType::Manual,
        )])
        .await?;
    let paused = h.run(&execution).await?;
    assert_eq!(paused.status, RunbookExecutionStatus::WaitingForManualStep);
    let started = paused.step_executions[0].started_at;
    assert!(started.is_some());
    let later = Harness {
        now: h.now + ChronoDuration::minutes(5),
        ..h
    };
    let again = later.run(&execution).await?;
    assert_eq!(again.status, RunbookExecutionStatus::WaitingForManualStep);
    assert_eq!(again.step_executions[0].started_at, started);
    assert_eq!(
        again.step_executions[0].status,
        RunbookStepExecutionStatus::WaitingForManualStep
    );
    // Nothing more is queued: only the run's start is.
    assert_eq!(later.queue.snapshot().len(), 1);
    assert_eq!(later.queue.snapshot().len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_runner_step_that_fails_unexplained_says_how_it_ended() -> TestResult {
    // Node's toStepResult: the Runner's error, else the exit code, else the
    // status the job ended in.
    let h = harness();
    let failed = h
        .run_reported(
            vec![h.runner_step("restart", "Restart the API")],
            failure(None, Some(2)),
        )
        .await?;
    assert_eq!(
        failed.step_executions[0].error_message.as_deref(),
        Some("Exit code 2")
    );
    assert_eq!(
        failed.status_message.as_deref(),
        Some("Step \"Restart the API\" failed: Exit code 2")
    );
    let failed = h
        .run_reported(
            vec![h.runner_step("restart", "Restart the API")],
            failure(Some(""), Some(7)),
        )
        .await?;
    assert_eq!(
        failed.step_executions[0].error_message.as_deref(),
        Some("Exit code 7")
    );

    // A job whose Runner stopped answering ends TimedOut, with nothing said.
    let execution = h
        .start(vec![h.runner_step("restart", "Restart the API")])
        .await?;
    h.run(&execution).await?;
    let job = h.claim()?;
    assert!(h
        .engine
        .heartbeat_job(job.job_id, h.runner_id, h.now + ChronoDuration::minutes(5))
        .is_err());
    let failed = h.run(&execution).await?;
    assert_eq!(failed.status, RunbookExecutionStatus::Failed);
    assert_eq!(
        failed.step_executions[0].error_message.as_deref(),
        Some("Step ended with status TimedOut")
    );
    assert_eq!(failed.step_executions[0].output.as_deref(), Some(""));
    Ok(())
}

#[tokio::test]
async fn a_runner_steps_output_is_kept_as_node_keeps_it() -> TestResult {
    let h = harness();
    // A step that succeeded has no error, whatever its Runner added.
    let done = h
        .run_reported(
            vec![h.runner_step("restart", "Restart the API")],
            RunnerJobResult {
                success: true,
                output: "x".repeat(60_000),
                structured_output: None,
                exit_code: Some(0),
                error_message: Some("a warning on stderr".to_string()),
            },
        )
        .await?;
    assert_eq!(done.status, RunbookExecutionStatus::Completed);
    assert_eq!(done.step_executions[0].error_message, None);
    assert_eq!(done.step_executions[0].exit_code, Some(0));
    // Its output keeps its first 50 000 bytes.
    let output = done.step_executions[0].output.clone().unwrap_or_default();
    assert_eq!(
        output,
        format!("{}\n... [output truncated]", "x".repeat(50_000))
    );
    Ok(())
}

#[tokio::test]
async fn a_run_walks_past_what_it_already_did_and_ends_once() -> TestResult {
    let h = harness();
    let execution = h
        .start(vec![
            h.runner_step("drain", "Drain the node"),
            h.runner_step("restart", "Restart the API"),
        ])
        .await?;
    h.run(&execution).await?;
    let drain = h.claim()?;
    h.report(&drain, success("drained")).await?;
    // The first step is recorded, and the second one is sent.
    let parked = h.run(&execution).await?;
    assert_eq!(parked.status, RunbookExecutionStatus::WaitingOnRunner);
    assert_eq!(
        parked.step_executions[0].status,
        RunbookStepExecutionStatus::Completed
    );
    let restart = h.claim()?;
    assert_eq!(restart.step_id, "restart");
    h.report(&restart, success("restarted")).await?;
    // The first step is walked past, not run again.
    let done = h.run(&execution).await?;
    assert_eq!(done.status, RunbookExecutionStatus::Completed);
    assert_eq!(done.step_executions[0].output.as_deref(), Some("drained"));
    assert_eq!(done.step_executions[1].output.as_deref(), Some("restarted"));
    assert_eq!(done.status_message, None);
    assert!(h.claim().is_err(), "nothing more is sent");
    // A run that ended is left as it is.
    let again = h.run(&execution).await?;
    assert_eq!(again.version, done.version);
    assert_eq!(again.status, RunbookExecutionStatus::Completed);
    Ok(())
}

#[tokio::test]
async fn a_run_whose_step_a_runner_holds_looks_again_later() -> TestResult {
    let h = harness();
    // It looks again when the step's time is up: its time limit, and 5 seconds for the Runner's
    // answer to come in. A step that may take long is looked at each minute.
    for (limit_ms, looks_after) in [(10_000, 16), (600_000, 61)] {
        let mut restart = h.runner_step("restart", "Restart the API");
        restart.timeout_in_ms = limit_ms;
        let execution = h.start(vec![restart]).await?;
        h.run(&execution).await?;
        let job = h.claim()?;
        h.queue.drain();
        let waiting = h.run(&execution).await?;
        assert_eq!(waiting.status, RunbookExecutionStatus::WaitingOnRunner);
        assert_eq!(
            waiting.next_look_at,
            Some(h.now + ChronoDuration::seconds(looks_after))
        );
        let queued = h.queue.drain();
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].runbook_execution_id, execution.id);
        assert_eq!(
            Some(queued[0].delay),
            ChronoDuration::seconds(looks_after).to_std().ok()
        );
        // The Runner keeps the job, and its result ends the step.
        h.report(&job, success("restarted")).await?;
        let done = h.run(&execution).await?;
        assert_eq!(done.status, RunbookExecutionStatus::Completed);
    }
    Ok(())
}

#[tokio::test]
async fn an_ai_step_runs_on_the_worker() -> TestResult {
    let h = harness();
    let mut ai = step("triage", "Triage the alert", RunbookStepType::Ai);
    ai.payload = json!({ "prompt": "Find what changed before the alert" });
    let done = h.run(&h.start(vec![ai]).await?).await?;
    assert_eq!(done.status, RunbookExecutionStatus::Completed);
    let output = done.step_executions[0].output.clone().unwrap_or_default();
    assert!(
        output.contains("Find what changed before the alert"),
        "{output}"
    );
    assert_eq!(done.step_executions[0].error_message, None);
    Ok(())
}

#[tokio::test]
async fn an_ai_step_without_a_prompt_says_what_to_do() -> TestResult {
    // AIStepExecutor.runAiStep: a prompt is trimmed, and none is refused
    // with what to do about it.
    let h = harness();
    for payload in [
        json!({}),
        json!({ "prompt": "  \n " }),
        json!({ "prompt": 7 }),
    ] {
        let mut ai = step("triage", "Triage the alert", RunbookStepType::Ai);
        ai.payload = payload;
        let failed = h.run(&h.start(vec![ai]).await?).await?;
        assert_eq!(failed.status, RunbookExecutionStatus::Failed);
        assert_eq!(
            failed.step_executions[0].error_message.as_deref(),
            Some("AI step has no prompt configured. Edit the step and describe what the AI should do.")
        );
        assert_eq!(failed.step_executions[0].output.as_deref(), Some(""));
    }
    Ok(())
}

#[tokio::test]
async fn a_step_nobody_picked_up_says_who_did_not_and_what_to_do() -> TestResult {
    // RunnerJobService.describeRunnerJobTimeout, kind "unclaimed", for a
    // runbook step: worded for the project's own agent or for the global
    // Runners.
    let h = harness();
    let mut global = step("check", "Check the API", RunbookStepType::JavaScript);
    global.runner_id = None;
    for (step, claim_window_ms, expected) in [
        (
            h.runner_step("restart", "Restart the API"),
            5_000,
            "No runbook agent picked up this step before the wait window expired. The agent may be offline — check that it is running and reachable, then try again."
                .to_string(),
        ),
        (
            global,
            5_000,
            "No global Runner picked up this step before the wait window expired. The global Runners may be busy with other steps or offline. Run the runbook again, raise the step's claim timeout, or pick one of your own Runners for the step."
                .to_string(),
        ),
    ] {
        let name = step.name.clone();
        let execution = h.start(vec![step]).await?;
        let parked = h.run(&execution).await?;
        let job_id = parked.step_executions[0]
            .runner_job_id
            .ok_or("no job sent")?;
        let later = h.now + ChronoDuration::milliseconds(claim_window_ms);
        let failed = h.engine.run_execution(execution.id, later).await?;
        assert_eq!(failed.status, RunbookExecutionStatus::Failed);
        assert_eq!(
            failed.step_executions[0].error_message.as_deref(),
            Some(expected.as_str())
        );
        assert_eq!(
            failed.status_message,
            Some(format!("Step \"{name}\" failed: {expected}"))
        );
        let job = h.engine.get_job(job_id).ok_or("job gone")?;
        assert_eq!(job.status, ou_runbook::RunnerJobStatus::TimedOut);
        assert_eq!(
            job.result.and_then(|r| r.error_message).as_deref(),
            Some(expected.as_str())
        );
    }
    Ok(())
}

/// A worker whose HTTP step answers only once the test lets it.
#[derive(Debug, Default)]
struct HeldWorker {
    started: Notify,
    release: Notify,
}

#[async_trait::async_trait]
impl WorkerStepExecutor for HeldWorker {
    async fn execute_http_step(&self, _step: &RunbookStep) -> RunnerJobResult {
        self.started.notify_one();
        self.release.notified().await;
        success("Status: 200 OK")
    }

    async fn execute_ai_step(
        &self,
        _step: &RunbookStep,
        _inputs: &Map<String, Value>,
    ) -> RunnerJobResult {
        success("not asked")
    }
}

#[tokio::test]
async fn a_run_cancelled_while_its_step_runs_stays_cancelled() -> TestResult {
    // RunRunbook.runExecution looks at the run again once a step is back:
    // one that ended meanwhile keeps its end, and nothing more runs.
    let worker = Arc::new(HeldWorker::default());
    let h = harness_with(worker.clone());
    let execution = h
        .start(vec![
            step("http", "Call the API", RunbookStepType::HttpRequest),
            h.runner_step("restart", "Restart the API"),
        ])
        .await?;
    let (ran, cancelled) = tokio::join!(h.run(&execution), async {
        worker.started.notified().await;
        let cancelled = h
            .engine
            .cancel_execution(execution.id, h.project_id, &InteractionProps::root(), h.now)
            .await;
        worker.release.notify_one();
        cancelled
    });
    let cancelled = cancelled?;
    let ran = ran?;
    assert_eq!(ran.status, RunbookExecutionStatus::Cancelled);
    assert_eq!(ran.version, cancelled.version);
    let stored = h.engine.get_execution(execution.id).ok_or("run gone")?;
    assert_eq!(stored.status, RunbookExecutionStatus::Cancelled);
    assert_eq!(stored.status_message, None, "it did not fail");
    assert!(h.claim().is_err(), "the next step is not sent");
    Ok(())
}

#[tokio::test]
async fn a_script_step_with_no_script_is_done_without_sending_anything() -> TestResult {
    // StepExecutors.dispatchToAgent: a script step with nothing to run is a
    // success at once (isNoOp) - no job, no wait for an agent.
    let h = harness();
    let mut bash = h.runner_step("noop", "Nothing yet");
    bash.script = String::new();
    let mut javascript = step("noop-js", "Nothing yet either", RunbookStepType::JavaScript);
    javascript.script = String::new();
    let mut blank = h.runner_step("blank", "Only spaces");
    blank.script = "  ".to_string();
    let execution = h.start(vec![bash, javascript, blank]).await?;
    let parked = h.run(&execution).await?;
    for noop in &parked.step_executions[..2] {
        assert_eq!(noop.status, RunbookStepExecutionStatus::Completed);
        assert_eq!(noop.output.as_deref(), Some(""));
        assert_eq!(noop.runner_job_id, None);
    }
    // A script of spaces is a script: it is sent.
    assert_eq!(parked.status, RunbookExecutionStatus::WaitingOnRunner);
    assert_eq!(h.claim()?.step_id, "blank");
    Ok(())
}
