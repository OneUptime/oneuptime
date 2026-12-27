//! One pass over a run: what its queue job does each time the run comes up. A pass takes the run
//! from its first step that is not settled as far as it goes: to its end, to a step a person or a
//! Runner is to act on, or to the end somebody gave the run meanwhile. Each step is written as it
//! starts and as it ends, so that the run can be followed on its page, and so that a pass whose
//! server stopped is taken up after the steps that are done.

use super::*;
use ou_runtime::faults::{caught, ENDED_ON_OWN_FAULT};
use ou_runtime::job_places::WaitsOutside as _;

/// How long an HTTP step is waited for past its own time limit, at which its request gives up.
const HTTP_STEP_GRACE: Duration = Duration::from_secs(60);

/// How long a Runner's answer is waited for past its step's time limit.
const RUNNER_ANSWER_GRACE: Duration = Duration::from_secs(5);

/// How soon a run looks again at a job no Runner has taken, at the latest.
const LOOK_WHILE_UNCLAIMED: Duration = Duration::from_secs(5 * 60);

/// How soon a run looks again at a job a Runner holds, unless its time is up before.
const LOOK_WHILE_HELD: Duration = Duration::from_secs(60);

/// How long past a deadline a run looks, so that it finds the deadline passed.
const LOOK_PAST_DEADLINE: Duration = Duration::from_secs(1);

/// The time a pass goes by.
#[derive(Debug, Clone, Copy)]
enum PassClock {
    /// The machine's.
    Machine,
    /// One moment, at which the whole pass takes place.
    #[cfg(any(test, feature = "testkit"))]
    StandsAt(DateTime<Utc>),
}

impl PassClock {
    fn now(self) -> DateTime<Utc> {
        match self {
            Self::Machine => Utc::now(),
            #[cfg(any(test, feature = "testkit"))]
            Self::StandsAt(moment) => moment,
        }
    }
}

/// Why a pass stops before its run is at its end.
enum Stop {
    /// Somebody else ended the run, which keeps the end they gave it.
    EndedElsewhere,
    /// The run waits for a person or for a Runner.
    Waits,
    /// The run could not be read, written or queued.
    Failed(EngineError),
}

impl From<EngineError> for Stop {
    fn from(error: EngineError) -> Self {
        Self::Failed(error)
    }
}

/// What a step came to.
enum StepOutcome {
    Done(RunnerJobResult),
    /// Its job is with a Runner, or waits for one: the run looks again then, unless the Runner's
    /// answer has it go on before.
    WaitsForRunner(DateTime<Utc>),
}

/// What a Runner's job says when its run looks at it.
enum JobLook {
    Ended,
    TimedOut(RunnerJobTimeoutKind),
    /// Still in its time; when to look again.
    InFlight(DateTime<Utc>),
}

impl RunbookExecutionEngine {
    /// Takes a run as far as it goes at `now`, and answers how it stands then.
    #[cfg(any(test, feature = "testkit"))]
    pub async fn run_execution(
        &self,
        execution_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<RunbookExecution, EngineError> {
        self.pass_over(execution_id, PassClock::StandsAt(now)).await
    }

    /// Takes a run as far as it goes, however long its steps take, and answers how it stands then.
    pub(crate) async fn work_on_run(
        &self,
        execution_id: Uuid,
    ) -> Result<RunbookExecution, EngineError> {
        self.pass_over(execution_id, PassClock::Machine).await
    }

    async fn pass_over(
        &self,
        execution_id: Uuid,
        clock: PassClock,
    ) -> Result<RunbookExecution, EngineError> {
        let run = self.read_run(execution_id).await?;
        // A run that has ended already is no pass to count.
        if run.status.is_terminal() {
            return Ok(run);
        }
        let started = Instant::now();
        let mut pass = Pass {
            engine: self,
            run,
            clock,
        };
        let (run, ended_elsewhere) = match pass.carry_out().await {
            Ok(()) | Err(Stop::Waits) => (pass.run, false),
            Err(Stop::EndedElsewhere) => (self.read_run(execution_id).await?, true),
            Err(Stop::Failed(error)) => return Err(error),
        };
        count_execution_pass(&run, ended_elsewhere, started);
        Ok(run)
    }
}

struct Pass<'a> {
    engine: &'a RunbookExecutionEngine,
    run: RunbookExecution,
    clock: PassClock,
}

impl Pass<'_> {
    async fn carry_out(&mut self) -> Result<(), Stop> {
        self.begin().await?;
        for index in 0..self.run.step_executions.len() {
            // A step that is settled is walked past: none that is done is carried out again.
            if !self.run.step_executions[index].status.is_settled() {
                self.take_step(index).await?;
            }
            if self.fails_the_run(index) {
                break;
            }
        }
        self.finish().await
    }

    /// Writes that the run is under way, before anything of it starts.
    async fn begin(&mut self) -> Result<(), Stop> {
        let next = self
            .run
            .step_executions
            .iter()
            .find(|state| !state.status.is_settled());
        let waits_for_a_person = self.run.status == RunbookExecutionStatus::WaitingForManualStep
            && next.is_some_and(|state| {
                state.status == RunbookStepExecutionStatus::WaitingForManualStep
            });
        if waits_for_a_person {
            return Err(Stop::Waits);
        }
        let is_under_way = matches!(
            self.run.status,
            RunbookExecutionStatus::Running | RunbookExecutionStatus::WaitingOnRunner
        );
        if is_under_way && self.run.started_at.is_some() {
            return Ok(());
        }
        self.run.status = RunbookExecutionStatus::Running;
        self.run.started_at.get_or_insert(self.clock.now());
        self.save().await
    }

    /// Carries out a step that is not settled, and writes what came of it.
    async fn take_step(&mut self, index: usize) -> Result<(), Stop> {
        let taken_up = Instant::now();
        let now = self.clock.now();
        let state = &mut self.run.step_executions[index];
        if state.status == RunbookStepExecutionStatus::WaitingForManualStep {
            return Err(self.wait_for_a_person(index).await);
        }
        let is_manual = state.step.step_type == RunbookStepType::Manual;
        if is_manual || is_approval_needed_before_running(state) {
            if is_manual {
                state.started_at.get_or_insert(now);
            }
            let step_type = state.step.step_type.clone();
            let stop = self.wait_for_a_person(index).await;
            if matches!(stop, Stop::Waits) {
                count_step(&step_type, "waiting", taken_up);
            }
            return Err(stop);
        }

        self.mark_running(index).await?;
        // An error in OneUptime's own code fails the step, and the run goes on where it may.
        let outcome = match caught(self.carry_out_step(index)).await {
            Ok(outcome) => outcome?,
            Err(panicked) => {
                let (number, run) = (index + 1, self.run.id);
                let what = panicked.with_place();
                tracing::error!("Step {number} of the runbook run {run} failed: {what}");
                StepOutcome::Done(failed_step_result(ENDED_ON_OWN_FAULT.to_string()))
            }
        };
        // The run may have ended while its step was carried out. What came of the step is then
        // not written, a job just sent for it is called back, and nothing more runs.
        if self.engine.has_run_ended(self.run.id).await? {
            if matches!(outcome, StepOutcome::WaitsForRunner(_)) {
                self.engine
                    .call_back_jobs(self.run.id, self.clock.now())
                    .await?;
            }
            return Err(Stop::EndedElsewhere);
        }
        match outcome {
            StepOutcome::Done(result) => self.record(index, result, taken_up).await,
            StepOutcome::WaitsForRunner(next_look_at) => {
                Err(self.park(index, next_look_at, taken_up).await)
            }
        }
    }

    /// Stops the run at a step until a person acts on it.
    async fn wait_for_a_person(&mut self, index: usize) -> Stop {
        self.run.step_executions[index].status = RunbookStepExecutionStatus::WaitingForManualStep;
        self.run.status = RunbookExecutionStatus::WaitingForManualStep;
        self.run.next_look_at = None;
        self.save().await.err().unwrap_or(Stop::Waits)
    }

    /// Writes that a step has started. One that is taken up again, as its Runner answered or as
    /// the server that worked on it stopped, keeps the start it has.
    async fn mark_running(&mut self, index: usize) -> Result<(), Stop> {
        let now = self.clock.now();
        let state = &mut self.run.step_executions[index];
        let is_running = matches!(
            state.status,
            RunbookStepExecutionStatus::Running | RunbookStepExecutionStatus::WaitingOnRunner
        );
        if is_running && state.started_at.is_some() {
            return Ok(());
        }
        state.status = RunbookStepExecutionStatus::Running;
        state.started_at = Some(now);
        self.run.status = RunbookExecutionStatus::Running;
        self.save().await
    }

    async fn carry_out_step(&mut self, index: usize) -> Result<StepOutcome, Stop> {
        let step = &self.run.step_executions[index].step;
        let result = match step.step_type.known() {
            // The step fails; what comes after it still runs where it may.
            None => failed_step_result(format!("Unknown step type: {}", step.step_type)),
            Some(RunbookStepType::HttpRequest) => self.send_http_request(step).await,
            Some(RunbookStepType::Ai) => self.ask_ai(index).await,
            // A script step with nothing to run is done at once, sending nothing.
            Some(RunbookStepType::JavaScript | RunbookStepType::Bash) if step.script.is_empty() => {
                RunnerJobResult {
                    success: true,
                    output: String::new(),
                    structured_output: None,
                    exit_code: None,
                    error_message: None,
                }
            }
            Some(step_type) => return self.leave_to_runner(index, step_type).await,
        };
        Ok(StepOutcome::Done(result))
    }

    async fn send_http_request(&self, step: &RunbookStep) -> RunnerJobResult {
        let limit_ms = resolve_step_timeout_ms(step.timeout_in_ms);
        let sent = async {
            let context = self.engine.build_http_step_context(&self.run, step).await;
            self.engine
                .worker_executor
                .execute_http_step_with_context(&context, step)
                .outside()
                .await
        };
        let wait = Duration::from_millis(limit_ms) + HTTP_STEP_GRACE;
        tokio::time::timeout(wait, sent)
            .await
            .unwrap_or_else(|_elapsed| out_of_time(limit_ms))
    }

    async fn ask_ai(&self, index: usize) -> RunnerJobResult {
        let run = &self.run;
        let context = AiStepExecutionContext {
            project_id: run.project_id,
            runbook_id: run.runbook_id,
            execution_id: run.id,
            runbook_name: &run.runbook_name_snapshot,
            incident_id: run.incident_id,
            alert_id: run.alert_id,
            scheduled_maintenance_id: run.scheduled_maintenance_id,
            triggered_by_user_id: run.triggered_by_user_id,
            previous_steps: &run.step_executions[..index],
        };
        let asked = self.engine.worker_executor.execute_ai_step_with_trigger(
            &context,
            run.trigger_type.as_ref(),
            run.trigger_details.as_ref(),
            &run.step_executions[index].step,
            &run.inputs,
        );
        tokio::time::timeout(Duration::from_millis(MAX_STEP_TIMEOUT_MS), asked)
            .await
            .unwrap_or_else(|_elapsed| out_of_time(MAX_STEP_TIMEOUT_MS))
    }

    /// Leaves a step to its Runner: sends its job, once, and looks at that job each time the run
    /// comes up again.
    async fn leave_to_runner(
        &mut self,
        index: usize,
        step_type: RunbookStepType,
    ) -> Result<StepOutcome, Stop> {
        let step = &self.run.step_executions[index].step;
        let claim_timeout_ms = clamp_claim_timeout_ms(step.claim_timeout_ms);
        let sent = self.engine.latest_step_job(self.run.id, &step.id).await?;
        let job = match sent {
            Some(job) => job,
            None => match self.send_job(step, step_type, claim_timeout_ms).await? {
                Ok(job) => job,
                Err(refusal) => return Ok(StepOutcome::Done(failed_step_result(refusal))),
            },
        };
        self.run.step_executions[index].runner_job_id = Some(job.job_id);

        let now = self.clock.now();
        match look_at_job(&job, claim_timeout_ms, now) {
            JobLook::Ended => Ok(StepOutcome::Done(step_result_of_job(&job))),
            JobLook::InFlight(next_look_at) => Ok(StepOutcome::WaitsForRunner(next_look_at)),
            JobLook::TimedOut(kind) => {
                let message = describe_step_job_timeout(&job, claim_timeout_ms, kind);
                if self.engine.time_job_out(&job, &message, now).await? {
                    return Ok(StepOutcome::Done(failed_step_result(message)));
                }
                // A Runner took the job or answered it since it was read: the next look tells.
                let next_look_at = now + LOOK_PAST_DEADLINE;
                Ok(StepOutcome::WaitsForRunner(next_look_at))
            }
        }
    }

    /// Sends a step's job to its Runner, or answers why the step cannot be carried out. It is
    /// asked before there is a job, so that the run says so even while no Runner is there.
    async fn send_job(
        &self,
        step: &RunbookStep,
        step_type: RunbookStepType,
        claim_timeout_ms: u64,
    ) -> Result<Result<RunnerJob, String>, Stop> {
        if let Some(refusal) = refusal_of_step(step_type, &step.payload) {
            return Ok(Err(refusal));
        }
        let chosen = self
            .engine
            .resolve_effective_runner_for_step(self.run.project_id, self.run.id, step, step_type)
            .await;
        let runner_id = match chosen {
            Ok(runner_id) => runner_id,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let now = self.clock.now();
        // A job no Runner of the project's own is named for goes to the global Runners, which run
        // a step for five minutes at most.
        let timeout_in_ms = if runs_on_global_runner(runner_id, step_type) {
            resolve_step_timeout_ms(step.timeout_in_ms).min(GLOBAL_RUNNER_MAX_STEP_TIMEOUT_MS)
        } else {
            resolve_step_timeout_ms(step.timeout_in_ms)
        };
        let job = RunnerJob {
            job_id: Uuid::new_v4(),
            project_id: self.run.project_id,
            runbook_execution_id: Some(self.run.id),
            runner_id,
            kubernetes_ai_agent_id: None,
            resource_ai_agent_id: None,
            cluster_identifier: None,
            resource_identifier: None,
            origin: RunnerJobOrigin::Runbook,
            step_id: step.id.clone(),
            step_type,
            status: RunnerJobStatus::Pending,
            script: step.script.clone(),
            payload: step.payload.clone(),
            inputs: Value::Object(self.run.inputs.clone()),
            trigger: self.run.trigger_type.clone().map(String::from),
            timeout_in_ms,
            created_at: now,
            claimed_at: None,
            lease_expires_at: None,
            resolved_secret_values: Vec::new(),
            result: None,
        };
        let refusal = self
            .engine
            .refusal_of_variables(&job, self.run.runbook_id)
            .await?;
        if let Some(refusal) = refusal {
            return Ok(Err(refusal));
        }
        self.engine
            .keep_new_job(&job, now + Duration::from_millis(claim_timeout_ms))
            .await?;
        Ok(Ok(job))
    }

    /// Hands the run back until its step's Runner answers, or until its next look, which is
    /// queued here.
    async fn park(&mut self, index: usize, next_look_at: DateTime<Utc>, taken_up: Instant) -> Stop {
        let now = self.clock.now();
        let state = &mut self.run.step_executions[index];
        state.status = RunbookStepExecutionStatus::WaitingOnRunner;
        count_step(&state.step.step_type, "waiting", taken_up);
        self.run.status = RunbookExecutionStatus::WaitingOnRunner;
        self.run.next_look_at = Some(next_look_at);
        self.engine.keep_parked_run(&mut self.run);
        let delay = (next_look_at - now).to_std().unwrap_or_default();
        match self.engine.queue_run(self.run.id, delay, now).await {
            Ok(()) => Stop::Waits,
            Err(error) => Stop::Failed(error),
        }
    }

    /// Writes what came of a step. A failure that ends the run is written with that end.
    async fn record(
        &mut self,
        index: usize,
        result: RunnerJobResult,
        taken_up: Instant,
    ) -> Result<(), Stop> {
        let state = &mut self.run.step_executions[index];
        record_step_result(state, result, self.clock.now(), taken_up);
        self.run.status = RunbookExecutionStatus::Running;
        self.run.next_look_at = None;
        // A run from before approvals moved to the step they guard still asks for one after it.
        let asks_for_approval = state.status == RunbookStepExecutionStatus::Completed
            && has_approval_after_step(&state.step)
            && !step_requires_approval_before_running(&state.step)
            && state.approved_at.is_none();
        if asks_for_approval {
            return Err(self.wait_for_a_person(index).await);
        }
        if self.fails_the_run(index) {
            return Ok(());
        }
        self.save().await
    }

    /// Whether a step failed that may not.
    fn fails_the_run(&self, index: usize) -> bool {
        let state = &self.run.step_executions[index];
        state.status == RunbookStepExecutionStatus::Failed && !state.step.continue_on_error
    }

    /// Ends the run: failed, saying which step failed and why, or completed.
    async fn finish(&mut self) -> Result<(), Stop> {
        if let Some(reason) = failure_reason(&self.run) {
            self.run.status = RunbookExecutionStatus::Failed;
            self.run.status_message = Some(reason);
        } else {
            self.run.status = RunbookExecutionStatus::Completed;
        }
        self.run.completed_at = Some(self.clock.now());
        self.run.next_look_at = None;
        self.save().await
    }

    async fn save(&mut self) -> Result<(), Stop> {
        let now = self.clock.now();
        if self.engine.save_run(&mut self.run, None, now).await? {
            Ok(())
        } else {
            Err(Stop::EndedElsewhere)
        }
    }
}

fn out_of_time(limit_ms: u64) -> RunnerJobResult {
    failed_step_result(format!(
        "This step did not finish within its time limit ({}).",
        describe_seconds(limit_ms)
    ))
}

/// How a step's job stands at `now`. A job is given up when no Runner took it in its claim window,
/// when the Runner that took it went quiet, or when its time ran out. Until then the run looks
/// again when the first of these may have come to pass, or before: what a Runner answered is found
/// then even if nothing had the run go on.
fn look_at_job(job: &RunnerJob, claim_timeout_ms: u64, now: DateTime<Utc>) -> JobLook {
    if job.status.is_terminal() {
        return JobLook::Ended;
    }
    let claim_deadline = job.created_at + Duration::from_millis(claim_timeout_ms);
    let look_at = if job.status == RunnerJobStatus::Pending {
        if now >= claim_deadline {
            return JobLook::TimedOut(RunnerJobTimeoutKind::Unclaimed);
        }
        claim_deadline.min(now + LOOK_WHILE_UNCLAIMED)
    } else {
        if job.lease_expires_at.is_some_and(|lease| now > lease) {
            return JobLook::TimedOut(RunnerJobTimeoutKind::LeaseExpired);
        }
        let deadline = job.claimed_at.unwrap_or(claim_deadline)
            + Duration::from_millis(job.timeout_in_ms)
            + RUNNER_ANSWER_GRACE;
        if now >= deadline {
            return JobLook::TimedOut(RunnerJobTimeoutKind::Overall);
        }
        let while_held = now + LOOK_WHILE_HELD;
        deadline.min(
            job.lease_expires_at
                .map_or(while_held, |lease| lease.max(while_held)),
        )
    };
    JobLook::InFlight(look_at + LOOK_PAST_DEADLINE)
}
