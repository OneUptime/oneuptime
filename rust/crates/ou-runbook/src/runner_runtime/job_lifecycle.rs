//! Claimed job lease lifecycle, `/metrics` & readiness HTTP router, and code-fix task polling.

use super::*;
use crate::code_agent::{
    CodeAgentRunOutcome, CodeFixBackendClient, CodeFixTaskType, InHouseCodeAgent,
    RecordPullRequestRequest, RunnerSandboxDriver, TaskHandlerRegistry, TaskHandlerSpec,
};
use crate::code_fix_log::{CodeFixTaskLog, CodeFixTaskLogger};
use crate::code_fix_task::{execute_code_fix_task, CodeFixTaskFinish, CodeFixTaskRun};
use crate::code_task_outcome::CodeTaskOutcomeReport;
use crate::git_host_guard::GitHostGuard;
use crate::governance::{RunnerJobResult, SecretRedactor};
use crate::server_api::RunnerCapabilitySet;
use axum::{extract::State, http::StatusCode, response::IntoResponse, routing::get, Json, Router};
use ou_runtime::app_metrics::automation::{record_runner_job, start_runner_job, RunnerJobKind};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::watch;
use uuid::Uuid;

// ============================================================================
// Running a Claimed Job: Start, Lease Renewal and Result Delivery
// ============================================================================

/// Node's `JOB_LEASE_MS` (RunbookExecutor.ts): how long after the server last
/// confirmed a job the Runner still counts it as its own.
pub const JOB_LEASE_MS: u64 = 30_000;

/// The result of a step the Runner did not start because the server said the
/// job is no longer its own (Node's `NOT_RUN_LEASE_LOST_MESSAGE`).
pub const NOT_RUN_LEASE_LOST_MESSAGE: &str = "The Runner did not run this step: when it was about to start it, the server answered that the job is no longer this Runner's (its lease lapsed and it was timed out, or it already ended).";

/// The result of a step the Runner did not start because the server said to
/// stop, followed by `: <reason>` (Node's `NOT_RUN_STOPPED_MESSAGE`).
pub const NOT_RUN_STOPPED_MESSAGE: &str =
    "The Runner did not run this step: when it was about to start it, OneUptime said to stop";

/// What the Runner knows of its lease on a job, as Node's `JobLease`.
#[derive(Debug)]
struct JobLease {
    /// Until when the server's last answer keeps the job this Runner's.
    confirmed_until: Instant,
    /// The server said the job is no longer this Runner's.
    is_lost: bool,
    /// The server said to stop (the first reason it gave).
    stop_reason: Option<String>,
}

impl JobLease {
    fn starting_now() -> Self {
        Self {
            confirmed_until: Instant::now() + Duration::from_millis(JOB_LEASE_MS),
            is_lost: false,
            stop_reason: None,
        }
    }

    /// Records the answer to a job heartbeat sent at `sent_at`, as Node's
    /// `noteStop`, `renewLease` and `markLeaseLost`: an answered heartbeat
    /// keeps the job the Runner's for another `JOB_LEASE_MS` from then.
    fn note(&mut self, outcome: JobHeartbeatOutcome, sent_at: Instant) {
        match outcome {
            JobHeartbeatOutcome::LeaseLost => {
                self.is_lost = true;
                return;
            }
            JobHeartbeatOutcome::Stop(reason) => {
                self.stop_reason.get_or_insert(reason);
            }
            JobHeartbeatOutcome::Renewed => {}
        }
        self.confirmed_until = self
            .confirmed_until
            .max(sent_at + Duration::from_millis(JOB_LEASE_MS));
    }

    /// Whether the job is still the Runner's after waiting `delay`.
    fn holds_after(&self, delay: Duration) -> bool {
        !self.is_lost
            && Instant::now()
                .checked_add(delay)
                .is_some_and(|next_attempt| next_attempt < self.confirmed_until)
    }
}

/// Tells the server a step is starting (Node's `markStepStarting`, 5s
/// timeout); returns why the step must not run, if the server's answers say
/// so. A heartbeat that goes unanswered does not keep the step from running:
/// the server may only be slow.
async fn mark_step_starting(
    client: &RunnerIngestClient,
    job_id: Uuid,
    lease: &Mutex<JobLease>,
) -> Option<String> {
    let sent_at = Instant::now();
    match client
        .heartbeat_job(
            job_id,
            Duration::from_millis(PRE_SPAWN_HEARTBEAT_TIMEOUT_MS),
        )
        .await
    {
        Ok(JobHeartbeatOutcome::LeaseLost) => {
            lease.lock().is_lost = true;
            return Some(NOT_RUN_LEASE_LOST_MESSAGE.to_string());
        }
        Ok(outcome) => lease.lock().note(outcome, sent_at),
        Err(_) => {}
    }
    lease
        .lock()
        .stop_reason
        .as_ref()
        .map(|reason| format!("{NOT_RUN_STOPPED_MESSAGE}: {reason}"))
}

/// Renews the lease every `every` while the step runs and its result is
/// delivered, as Node's `renewLeaseInBackground` interval: each heartbeat is
/// sent on its own, so a slow answer never holds up the next or the step,
/// and none is sent once the job is lost. A stop the server asks for once
/// the step has started is noted, never acted on: the step is left to
/// finish and its result is reported.
async fn renew_lease_in_background(
    client: RunnerIngestClient,
    job_id: Uuid,
    every: Duration,
    lease: Arc<Mutex<JobLease>>,
) {
    let mut ticker = tokio::time::interval(every.max(Duration::from_millis(1)));
    ticker.tick().await;
    loop {
        ticker.tick().await;
        if lease.lock().is_lost {
            return;
        }
        let client = client.clone();
        let lease = lease.clone();
        tokio::spawn(async move {
            let sent_at = Instant::now();
            if let Ok(outcome) = client.heartbeat_job(job_id, Duration::from_secs(30)).await {
                lease.lock().note(outcome, sent_at);
            }
        });
    }
}

/// Runs a claimed job's step unless it is refused or not the Runner's to
/// run (Node's `runStep`).
async fn run_step(
    client: &RunnerIngestClient,
    executor: &RunnerStepExecutor,
    job: &ClaimedRunnerJob,
    lease: &Mutex<JobLease>,
) -> RunnerJobResult {
    // A step this Runner refuses is reported without asking the server,
    // as Node's `prepareStep` refuses before `markStepStarting`.
    let not_run = match executor.refusal(job) {
        Some(refusal) => Some(refusal),
        None => mark_step_starting(client, job.job_id, lease).await,
    };
    match not_run {
        Some(message) => RunnerJobResult {
            success: false,
            output: String::new(),
            structured_output: None,
            exit_code: None,
            error_message: Some(message),
        },
        None => executor.execute(job).await,
    }
}

/// Runs a claimed job as Node's `Executor.executeAndReport` does: refuses
/// it or tells the server it is starting (`run_step`), runs it to the end
/// while the lease is renewed beside it (`renew_lease_in_background`), and
/// delivers its double-redacted result while the lease holds
/// (`deliver_job_result`). `Ok(false)`: the server did not take the result.
pub fn run_claimed_job_lifecycle<'a>(
    client: &'a RunnerIngestClient,
    executor: &'a RunnerStepExecutor,
    job: ClaimedRunnerJob,
    job_heartbeat_interval: Duration,
) -> BoxedFuture<'a, Result<bool, RunnerRuntimeError>> {
    Box::pin(run_claimed_job(
        client,
        executor,
        job,
        job_heartbeat_interval,
    ))
}

async fn run_claimed_job(
    client: &RunnerIngestClient,
    executor: &RunnerStepExecutor,
    job: ClaimedRunnerJob,
    job_heartbeat_interval: Duration,
) -> Result<bool, RunnerRuntimeError> {
    let (_step_ok, _err_msg, delivered) =
        run_claimed_job_detailed(client, executor, job, job_heartbeat_interval).await;
    delivered
}

pub(super) async fn run_claimed_job_detailed(
    client: &RunnerIngestClient,
    executor: &RunnerStepExecutor,
    job: ClaimedRunnerJob,
    job_heartbeat_interval: Duration,
) -> (bool, Option<String>, Result<bool, RunnerRuntimeError>) {
    let subtype = step_type_name(job.step_type);
    let started = Instant::now();
    let _active_guard = start_runner_job(RunnerJobKind::Runbook);
    let lease = Arc::new(Mutex::new(JobLease::starting_now()));
    let renewals = tokio::spawn(renew_lease_in_background(
        client.clone(),
        job.job_id,
        job_heartbeat_interval,
        lease.clone(),
    ));
    let result = run_step(client, executor, &job, &lease).await;
    let step_succeeded = result.success;
    let step_error = result.error_message.clone();
    let delivered = client
        .deliver_job_result(
            job.job_id,
            &result,
            Box::new(|delay| lease.lock().holds_after(delay)),
        )
        .await;
    renewals.abort();
    let outcome = match &delivered {
        Ok(_) if step_succeeded => "success",
        Ok(_) => "failed",
        Err(_) => "error",
    };
    record_runner_job(
        RunnerJobKind::Runbook,
        &subtype,
        outcome,
        started.elapsed().as_secs_f64() * 1000.0,
    );
    (step_succeeded, step_error, delivered)
}

// ============================================================================
// Metrics Server (`/metrics`, `/metrics/queue-size`, `/status/*`, `/health`) &
// RunnerRuntime
// ============================================================================

/// Heartbeats in a row that may fail before the Runner says it is not ready
/// (Node's `MAX_CONSECUTIVE_HEARTBEAT_FAILURES`, Utils/RunnerReadiness.ts).
pub const MAX_CONSECUTIVE_HEARTBEAT_FAILURES: u32 = 3;

/// What `/status/ready` answers from, as Node's `RunnerReadiness`: whether
/// OneUptime has answered a heartbeat yet (Node's registration is that
/// heartbeat), and how many heartbeats since the last it answered failed,
/// and why the last one did.
#[derive(Debug, Default)]
struct Readiness {
    registered: bool,
    failures_in_a_row: u32,
    last_failure: Option<String>,
}

/// Shared runtime metrics & capability state exposed on `PORT` (`3875`).
#[derive(Debug)]
pub struct RunnerMetricsState {
    /// Active effective capabilities (updated on every 60s heartbeat).
    pub capabilities: RwLock<RunnerCapabilitySet>,
    /// Currently executing runbook/AI jobs.
    pub active_jobs: AtomicU64,
    /// Total completed runbook/AI jobs.
    pub completed_jobs: AtomicU64,
    /// Total failed runbook/AI jobs.
    pub failed_jobs: AtomicU64,
    /// Optional code-fix backend client for KEDA pending task count scraping.
    pub code_fix_client: Option<CodeFixBackendClient>,
    /// The queue size OneUptime last gave and until when it is kept (10s).
    /// Held while OneUptime is asked, so requests that arrive meanwhile
    /// wait for that answer instead of asking again (Node's
    /// `inFlightQueueSizeFetch`).
    cached_queue_size: tokio::sync::Mutex<Option<(u64, Instant)>>,
    readiness: Mutex<Readiness>,
}

impl RunnerMetricsState {
    /// Creates metrics state with initial capabilities and optional code-fix client.
    pub fn new(
        initial_caps: RunnerCapabilitySet,
        code_fix_client: Option<CodeFixBackendClient>,
    ) -> Self {
        Self {
            capabilities: RwLock::new(initial_caps),
            active_jobs: AtomicU64::new(0),
            completed_jobs: AtomicU64::new(0),
            failed_jobs: AtomicU64::new(0),
            code_fix_client,
            cached_queue_size: tokio::sync::Mutex::new(None),
            readiness: Mutex::new(Readiness::default()),
        }
    }

    /// OneUptime answered a heartbeat: the Runner is registered, and no
    /// heartbeat has failed since (Node's `markRegistered` and
    /// `markHeartbeatSuccess`).
    pub fn note_heartbeat_answered(&self) {
        let mut readiness = self.readiness.lock();
        readiness.registered = true;
        readiness.failures_in_a_row = 0;
        readiness.last_failure = None;
    }

    /// A heartbeat got no answer that OneUptime accepted, for `reason`
    /// (Node's `markHeartbeatFailure`).
    pub fn note_heartbeat_failed(&self, reason: &str) {
        let mut readiness = self.readiness.lock();
        readiness.failures_in_a_row = readiness.failures_in_a_row.saturating_add(1);
        readiness.last_failure = Some(reason.to_string());
    }

    /// Why the Runner is not ready, in Node's words (`RunnerReadiness.checkReady`):
    /// OneUptime has answered no heartbeat yet, or the last
    /// `MAX_CONSECUTIVE_HEARTBEAT_FAILURES` or more failed. `None` when it is.
    pub fn why_not_ready(&self) -> Option<String> {
        let readiness = self.readiness.lock();
        if !readiness.registered {
            return Some("Runner is not registered with the OneUptime server yet.".to_string());
        }
        if readiness.failures_in_a_row < MAX_CONSECUTIVE_HEARTBEAT_FAILURES {
            return None;
        }
        let detail = readiness
            .last_failure
            .as_ref()
            .map(|reason| format!(" ({reason})"))
            .unwrap_or_default();
        Some(format!(
            "Runner has failed {} consecutive heartbeats{detail}.",
            readiness.failures_in_a_row
        ))
    }

    /// The number of code-fix tasks waiting, which KEDA scales the code-fix
    /// lane by, as Node's `/metrics/queue-size` (API/Metrics.ts): `0`,
    /// without asking, when the Runner takes no code fixes (and the kept
    /// count is forgotten); else the count OneUptime gave less than 10s ago,
    /// or a fresh one, kept for 10s. A count OneUptime does not give is an
    /// error, and nothing is kept.
    pub fn get_queue_size(&self) -> BoxedFuture<'_, Result<u64, RunnerRuntimeError>> {
        Box::pin(self.fetch_queue_size())
    }

    async fn fetch_queue_size(&self) -> Result<u64, RunnerRuntimeError> {
        let mut cached = self.cached_queue_size.lock().await;
        if !self.capabilities.read().can_run_code_fix_tasks {
            *cached = None;
            return Ok(0);
        }
        if let Some((value, _)) = cached.filter(|(_, expires)| Instant::now() < *expires) {
            return Ok(value);
        }
        let fetched = match &self.code_fix_client {
            Some(client) => client
                .get_pending_task_count()
                .await
                .map_err(|err| RunnerRuntimeError::Ingest(err.to_string()))?,
            None => 0,
        };
        *cached = Some((
            fetched,
            Instant::now() + Duration::from_millis(QUEUE_SIZE_CACHE_TTL_MS),
        ));
        Ok(fetched)
    }
}

/// Builds the Runner's HTTP router: `/metrics`, `/metrics/queue-size`, the
/// probes Node's Runner answers (`/status`, `/status/live`, `/status/ready`;
/// the Helm chart's startup, liveness and readiness probes and the Compose
/// healthcheck ask them), and `/health`.
pub fn build_metrics_router(state: Arc<RunnerMetricsState>) -> Router {
    Router::new()
        .route("/metrics/queue-size", get(handle_metrics_queue_size))
        .route("/metrics", get(handle_prometheus_metrics))
        .route("/status", get(handle_runner_health))
        .route("/status/live", get(handle_runner_health))
        .route("/status/ready", get(handle_runner_ready))
        .route("/health", get(handle_runner_health))
        .with_state(state)
}

/// Node's `/status/ready` for the Runner: `{"status":"ok"}` once ready, else
/// a 500 (Node's `ServerException`) whose message says why.
async fn handle_runner_ready(State(state): State<Arc<RunnerMetricsState>>) -> impl IntoResponse {
    match state.why_not_ready() {
        None => (StatusCode::OK, Json(json!({ "status": "ok" }))),
        Some(reason) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "message": reason })),
        ),
    }
}

async fn handle_metrics_queue_size(
    State(state): State<Arc<RunnerMetricsState>>,
) -> impl IntoResponse {
    match state.get_queue_size().await {
        Ok(queue_size) => (StatusCode::OK, Json(json!({ "queueSize": queue_size }))),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        ),
    }
}

pub(super) async fn handle_prometheus_metrics(
    State(state): State<Arc<RunnerMetricsState>>,
) -> impl IntoResponse {
    let active = state.active_jobs.load(Ordering::Relaxed);
    let completed = state.completed_jobs.load(Ordering::Relaxed);
    let failed = state.failed_jobs.load(Ordering::Relaxed);
    let mut body = format!(
        "# TYPE oneuptime_runner_active_jobs gauge\noneuptime_runner_active_jobs {active}\n\
         # TYPE oneuptime_runner_jobs_completed_total counter\noneuptime_runner_jobs_completed_total {completed}\n\
         # TYPE oneuptime_runner_jobs_failed_total counter\noneuptime_runner_jobs_failed_total {failed}\n"
    );
    // A queue size OneUptime does not give is left out, not reported as 0.
    if let Ok(queue_size) = state.get_queue_size().await {
        body.push_str(&format!(
            "# TYPE oneuptime_runner_code_fix_queue_size gauge\noneuptime_runner_code_fix_queue_size {queue_size}\n"
        ));
    }
    let app_metrics = ou_runtime::app_metrics::prometheus_text();
    if !app_metrics.is_empty() {
        body.push_str(&app_metrics);
    }
    (StatusCode::OK, body)
}

async fn handle_runner_health() -> impl IntoResponse {
    (StatusCode::OK, Json(json!({ "status": "ok" })))
}

/// Outcome of executing one claimed code-fix task via [`poll_code_fix_work_once`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeFixPollOutcome {
    /// Claimed task ID.
    pub task_id: String,
    /// Task type executed.
    pub task_type: CodeFixTaskType,
    /// Final status reported to `/api/ai-agent-task/update-task-status` (`"Completed"` or `"Error"`).
    pub reported_status: String,
    /// Agent run outcome when execution completed without error.
    pub run_outcome: Option<CodeAgentRunOutcome>,
    /// Error message when execution failed.
    pub error_message: Option<String>,
}

/// RAII cleanup guard ensuring temporary code-fix workspaces are removed on drop.
struct CodeFixWorkspaceCleanup(PathBuf);

impl Drop for CodeFixWorkspaceCleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// RAII guard stopping the background code-fix task lease heartbeat on drop.
struct CodeFixHeartbeatGuard {
    stop_tx: watch::Sender<bool>,
    handle: tokio::task::JoinHandle<()>,
}

impl CodeFixHeartbeatGuard {
    fn spawn(client: CodeFixBackendClient, interval: Duration) -> Self {
        let (stop_tx, mut stop_rx) = watch::channel(false);
        let tick_every = interval.max(Duration::from_millis(25));
        let handle = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(tick_every);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            // Skip immediate tick so we heartbeat after the first interval.
            ticker.tick().await;
            loop {
                tokio::select! {
                    biased;
                    _ = wait_for_shutdown(&mut stop_rx) => break,
                    _ = ticker.tick() => {
                        let _ = client.alive().await;
                    }
                }
            }
        });
        Self { stop_tx, handle }
    }
}

impl Drop for CodeFixHeartbeatGuard {
    fn drop(&mut self) {
        let _ = self.stop_tx.send(true);
        self.handle.abort();
    }
}

/// Reports a task's final status with bounded retry backoff.
///
/// Mirrors legacy Node `PollCodeFixWork.ts`: when reporting `"NoFixFound"` to
/// an older server that rejects it with HTTP 400, falls back to `"Completed"`
/// so the task is not left stranded until the stale-run sweeper kills it.
async fn report_code_fix_final_status(
    client: &CodeFixBackendClient,
    task_id: &str,
    status: &str,
    status_message: Option<&str>,
    pull_request_urls: &[String],
    unrecorded_pull_requests: &[RecordPullRequestRequest],
    outcome: Option<&CodeTaskOutcomeReport>,
) -> String {
    let mut rejected_with_400 = false;
    for attempt in 0..CODE_FIX_FINAL_STATUS_RETRIES {
        match client
            .update_task_status_report(
                task_id,
                status,
                status_message,
                pull_request_urls,
                unrecorded_pull_requests,
                outcome,
            )
            .await
        {
            Ok(_) => return status.to_string(),
            Err((Some(400), _)) => {
                rejected_with_400 = true;
                break;
            }
            Err(_) => {}
        }
        if attempt + 1 < CODE_FIX_FINAL_STATUS_RETRIES {
            tokio::time::sleep(Duration::from_millis(250 * (1u64 << attempt))).await;
        }
    }

    if status == "NoFixFound" && rejected_with_400 {
        for attempt in 0..CODE_FIX_FINAL_STATUS_RETRIES {
            if client
                .update_task_status_report(task_id, "Completed", status_message, &[], &[], None)
                .await
                .is_ok()
            {
                return "Completed".to_string();
            }
            if attempt + 1 < CODE_FIX_FINAL_STATUS_RETRIES {
                tokio::time::sleep(Duration::from_millis(250 * (1u64 << attempt))).await;
            }
        }
    }

    status.to_string()
}

/// Executes a single `PollCodeFixWork` iteration (Node's `PollCodeFixWork.ts` and its task
/// handlers): checks effective capabilities, polls `/api/ai-agent-task/get-pending-task`,
/// marks the task `InProgress`, keeps the lease alive with `/api/ai-agent/alive`, runs
/// the task ([`execute_code_fix_task`]) while writing each step to its log
/// (`/api/ai-agent-task-log/create-log`), and reports how it ended: `Completed`,
/// `NoFixFound` (falling back to `Completed` on a server that refuses it) or `Error` with
/// the reason. A look-up that fails, or a task without a repository, ends in `Error`.
pub async fn poll_code_fix_work_once(
    client: &CodeFixBackendClient,
    config: &RunnerConfig,
    standing: &RunnerStanding,
) -> Result<Option<CodeFixPollOutcome>, RunnerRuntimeError> {
    if !standing.capabilities().can_run_code_fix_tasks {
        return Ok(None);
    }

    let pending_resp = client
        .get_pending_task()
        .await
        .map_err(|err| RunnerRuntimeError::Ingest(err.to_string()))?;

    let Some(task) = pending_resp.get("task").filter(|v| v.is_object()) else {
        return Ok(None);
    };
    let Some(task_id) = task
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
    else {
        return Ok(None);
    };

    // A server from before the task type sends none: such a task is a fix of an
    // exception. A type this Runner has no handler for is an error, never another task.
    let raw_task_type = task
        .get("taskType")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|raw| !raw.is_empty());
    let parsed_task_type =
        raw_task_type.map_or(Some(CodeFixTaskType::FixException), CodeFixTaskType::parse);
    let task_type = parsed_task_type.unwrap_or(CodeFixTaskType::FixException);

    // Notify server we are starting the claimed task (idempotent with server-side claim).
    if let Err(err) = client
        .update_task_status(&task_id, "InProgress", None)
        .await
    {
        return Err(RunnerRuntimeError::Ingest(err.to_string()));
    }

    let metric_subtype = raw_task_type.unwrap_or("FixException");
    let started = Instant::now();
    let _active_guard = start_runner_job(RunnerJobKind::CodeFix);

    // Keep the task lease / agent liveness fresh throughout clone, agent run, and push.
    let _lease_heartbeat = CodeFixHeartbeatGuard::spawn(
        client.clone(),
        Duration::from_millis(config.job_heartbeat_interval_ms),
    );

    let redactor = SecretRedactor::new();
    if let Some(ref key) = config.runner_key {
        redactor.register(key, "runnerKey");
    }
    let redactor = Arc::new(redactor);

    let registry = TaskHandlerRegistry::new();
    let handler = parsed_task_type.and_then(|task_type| registry.get(task_type));
    let context = handler.map_or("Code fix", |handler| handler.label);
    let logger = CodeFixTaskLogger::start(client.clone(), &task_id, context, redactor.clone());
    let log = logger.log();
    log.info(format!(
        "Starting {context} for task type: {}",
        raw_task_type.unwrap_or("FixException")
    ));

    let result = match handler {
        None => Err(format!(
            "No handler registered for task type: {}",
            raw_task_type.unwrap_or_default()
        )),
        Some(handler) => {
            run_code_fix_task(CodeFixTaskInputs {
                client,
                config,
                standing,
                task,
                task_id: &task_id,
                task_type,
                handler,
                log: &log,
                redactor: &redactor,
            })
            .await
        }
    };

    let (status, message, urls, unrecorded, outcome, run_outcome, error_message) = match result {
        Ok(finish) => {
            if finish.status == "Completed" {
                log.info(format!("Task completed: {}", finish.message));
            } else {
                log.warning(format!("Task did not succeed: {}", finish.message));
            }
            (
                finish.status,
                finish.message,
                finish.pull_request_urls,
                finish.unrecorded_pull_requests,
                finish.outcome,
                finish.run_outcome,
                None,
            )
        }
        Err(reason) => {
            let reason = redactor.redact(&reason, &[]);
            log.error(format!("Task failed: {reason}"));
            (
                "Error",
                reason.clone(),
                Vec::new(),
                Vec::new(),
                None,
                None,
                Some(reason),
            )
        }
    };
    // Every line reaches the task's page before the status that ends it.
    logger.finish().await;

    let metric_outcome = match status {
        "Completed" => "success",
        "NoFixFound" => "no_fix_found",
        _ => "error",
    };
    record_runner_job(
        RunnerJobKind::CodeFix,
        metric_subtype,
        metric_outcome,
        started.elapsed().as_secs_f64() * 1000.0,
    );

    let status_message = (!message.is_empty()).then_some(message.as_str());
    let reported = report_code_fix_final_status(
        client,
        &task_id,
        status,
        status_message,
        &urls,
        &unrecorded,
        outcome.as_ref(),
    )
    .await;
    Ok(Some(CodeFixPollOutcome {
        task_id,
        task_type,
        reported_status: reported,
        run_outcome,
        error_message,
    }))
}

struct CodeFixTaskInputs<'a> {
    client: &'a CodeFixBackendClient,
    config: &'a RunnerConfig,
    standing: &'a RunnerStanding,
    task: &'a Value,
    task_id: &'a str,
    task_type: CodeFixTaskType,
    handler: &'a TaskHandlerSpec,
    log: &'a CodeFixTaskLog,
    redactor: &'a Arc<SecretRedactor>,
}

/// Prepares the task's workspace and agent, and runs it.
async fn run_code_fix_task(inputs: CodeFixTaskInputs<'_>) -> Result<CodeFixTaskFinish, String> {
    let CodeFixTaskInputs {
        client,
        config,
        standing,
        task,
        task_id,
        task_type,
        handler,
        log,
        redactor,
    } = inputs;
    let workspace_dir = config
        .temp_dir
        .join(format!("oneuptime-code-fix-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&workspace_dir)
        .map_err(|err| format!("failed to prepare code-fix workspace: {err}"))?;
    let _cleanup = CodeFixWorkspaceCleanup(workspace_dir.clone());
    log.info(format!("Created workspace: {}", workspace_dir.display()));

    let mut sandbox_cfg = config.sandbox_config();
    sandbox_cfg.require_isolated_sandbox = standing.is_global_runner();
    let sandbox = RunnerSandboxDriver::new(sandbox_cfg);
    let agent = InHouseCodeAgent::new(Arc::new(client.clone()), sandbox, redactor.clone())
        .with_task_log(log.clone());

    let run = CodeFixTaskRun {
        client,
        agent: &agent,
        handler,
        task,
        task_id,
        task_type,
        log,
        redactor,
        workspace_dir: &workspace_dir,
        temp_dir: &config.temp_dir,
        git_hosts: GitHostGuard::new(standing.is_global_runner())
            .with_local_repositories(config.allows_local_repositories),
        unrecorded_pull_requests: parking_lot::Mutex::new(Vec::new()),
        github_tokens: parking_lot::Mutex::new(Vec::new()),
    };
    let result = execute_code_fix_task(&run).await;
    revoke_github_tokens(
        client,
        &config.github_api_url,
        run.github_tokens.into_inner(),
    )
    .await;
    log.info("Cleaning up workspace...");
    result
}

/// THE GITHUB TOKENS A CODE-FIX RUN WAS HANDED END WITH THE RUN (Node's
/// `RepositoryTokenRevocation`): GitHub keeps a repository's token good for an hour, and for
/// the rest of it the token would still push to the repository from wherever it was read. A
/// token GitHub could not be asked about runs out on its own, and the attempt is logged -
/// never the token. A repository on another Git server is reached with its connection's own
/// token, which is never revoked here.
async fn revoke_github_tokens(client: &CodeFixBackendClient, api_url: &str, tokens: Vec<String>) {
    for token in tokens {
        match client.revoke_github_token(api_url, &token).await {
            Ok(204) => {}
            Ok(status) => tracing::warn!(
                "GitHub did not revoke a repository token this run was handed (HTTP {status}); it ends on its own within the hour it was minted for."
            ),
            Err(error) => tracing::warn!(
                "Could not ask GitHub to revoke a repository token this run was handed ({error}); it ends on its own within the hour it was minted for."
            ),
        }
    }
}
