//! What the monitor ingest routes queue, applied by the worker (#13706 step
//! 3): Node's telemetry worker jobs for a probe's check (`ProcessProbeIngest`)
//! and the other monitor reports. ou-ingest queues each report on the
//! worker's MonitorIngest queue as a job named for what it is
//! ([`ingest_job`]), as Node queues it on `QueueName.MonitorIngest`; the
//! handler [`register`] puts on the worker's job dictionary for that name,
//! having the worker work that queue, applies it as Node's job does. A report Node drops as bad data no attempt
//! changes (`isNonActionableIngestError`) completes its job; a database or
//! write failure fails it, and the worker tries it again as the queue's
//! policy says (Node's MonitorIngest queue: three attempts, five seconds
//! before the second and ten before the third). A request or an email, which
//! comes once, waits instead while the failure may pass
//! ([`crate::waiting_messages`]).

use crate::evaluation_summary::OnCallPageTiming;
use crate::evaluator::{id_in, Evaluation, EvaluationError, PgMonitorEvaluator};
use crate::incoming_request_stores::PeekError;
use crate::json::is_uuid;
use crate::requests_at_once::ROOM_WITHIN;
use crate::url_in_text::write_probe_response;
use crate::waiting_messages::MessagePlace;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_jobs::{EnqueueJob, JobError};
use ou_workers::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use ou_workers::queues::QueueName;
use ou_workers::WorkerRuntime;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// The names of the monitor reports' jobs (Node's `TelemetryType`s).
pub mod jobs {
    use ou_model_hooks::probe_status_monitors;

    /// A probe's check of a monitor (`{"probeId", "probeMonitorResponse"}`).
    pub const PROBE_INGEST: &str = "probe-ingest";
    /// A request for an Incoming Request monitor
    /// (`IncomingRequestIngestJobData`, [`crate::incoming_request`]).
    pub const INCOMING_REQUEST_INGEST: &str = "incoming-request-ingest";
    /// A monitor's coalesced waiting incoming requests
    /// (`IncomingRequestPendingJobData`, Node's `TelemetryType.IncomingRequestPending`).
    pub const INCOMING_REQUEST_PENDING: &str = "incoming-request-pending";
    /// A sweep-dispatched monitor evaluation job
    /// (`MonitorSweepEvaluationJobData`, Node's `monitor-sweep-evaluation`). The hooks of monitors
    /// queue it too, for a Probe Status monitor that was saved.
    pub const MONITOR_SWEEP_EVALUATION: &str = probe_status_monitors::MONITOR_SWEEP_EVALUATION;
}

/// The queue monitor reports wait in (Node's `QueueName.MonitorIngest`).
pub const QUEUE: QueueName = QueueName::MonitorIngest;

/// A monitor report for the worker: the job `job_name` on [`QUEUE`], carrying
/// `data`, written as the worker writes a job it queues by name, and tried as
/// often as the queue's policy says.
pub fn ingest_job(job_name: &str, data: Value) -> EnqueueJob {
    let mut job = EnqueueJob::new(
        QUEUE.as_str(),
        json!({
            "jobName": job_name,
            "isScheduledRun": false,
            "dueAt": Utc::now().to_rfc3339(),
            "data": data,
        }),
    );
    job.max_attempts = QUEUE.policy().retry.max_attempts;
    job
}

/// Deduplication key for a monitor's waiting `incoming-request-pending` job
/// (`TelemetryQueueService.getIncomingRequestPendingDeduplicationId`).
pub fn incoming_request_pending_dedup_key(secret_key_hash: &str) -> String {
    format!("incoming-request-pending-{secret_key_hash}")
}

/// Builds a `keepLastIfActive`-deduplicated `incoming-request-pending` job on
/// [`QUEUE`] (`TelemetryQueueService.addIncomingRequestPendingJob`). It says the monitor's
/// `project`, where that is known: a large request waits for the memory that others of it take.
pub fn incoming_request_pending_job(
    secret_key_hash: &str,
    project: Option<Uuid>,
    delay: Duration,
) -> EnqueueJob {
    let mut job = ingest_job(
        jobs::INCOMING_REQUEST_PENDING,
        json!({
            "secretKeyHash": secret_key_hash,
            "projectId": project,
        }),
    );
    job.delay = delay;
    job.waiting_dedup_key = Some(incoming_request_pending_dedup_key(secret_key_hash));
    job
}

/// Deduplication key for a sweep-dispatched monitor evaluation job
/// (`TelemetryQueueService.addMonitorSweepEvaluationJobsBulk`).
pub fn monitor_sweep_evaluation_dedup_key(kind: &str, monitor_id: Uuid) -> String {
    format!("monitor-sweep-{kind}-{monitor_id}")
}

/// Builds a `keepLastIfActive`-deduplicated `monitor-sweep-evaluation` job on
/// [`QUEUE`] (`TelemetryQueueService.addMonitorSweepEvaluationJobsBulk`).
pub fn monitor_sweep_evaluation_job(
    kind: &str,
    monitor_id: Uuid,
    project_id: Uuid,
    payload: Value,
) -> EnqueueJob {
    let mut job = ingest_job(
        jobs::MONITOR_SWEEP_EVALUATION,
        json!({
            "kind": kind,
            "monitorId": monitor_id.to_string(),
            "projectId": project_id.to_string(),
            "payload": payload,
        }),
    );
    job.waiting_dedup_key = Some(monitor_sweep_evaluation_dedup_key(kind, monitor_id));
    job
}

/// Node's refusal of a result that names another probe (`ProbeReportIdentity`).
pub const PROBE_REPORTS_ONLY_ITS_OWN_RESULTS_MESSAGE: &str =
    "A probe can only report its own results. This result names a different probe.";
/// Node's refusal of a result queued without the probe that sent it.
pub const REPORTING_PROBE_NOT_KNOWN_MESSAGE: &str =
    "This probe result does not say which probe sent it.";
/// Node's refusal of a queued check with no check in it.
pub const PROBE_RESPONSE_NOT_FOUND_MESSAGE: &str = "ProbeMonitorResponse not found";

/// Why a queued report was not applied.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IngestError {
    /// Bad data no attempt changes: the report is dropped, as Node completes
    /// the job of a non-actionable ingest error.
    #[error("{0}")]
    Dropped(String),
    /// A failure a later attempt may not meet: the report is retried.
    #[error("{0}")]
    Retry(String),
    /// A failure that passes: the database did not answer just then, or somebody else was
    /// changing the monitor. The report is retried, and for longer when it comes once.
    #[error("{0}")]
    Passing(String),
    /// Nothing failed: others take the memory that the report needs. Its job comes again a moment
    /// later, which is not one of its attempts.
    #[error("{0}")]
    NotItsTurn(String),
}

impl IngestError {
    /// What `words` say of a database that failed with `error`.
    pub(crate) fn of_database(error: &sqlx::Error, words: String) -> Self {
        if ou_jobs::may_pass(error) {
            Self::Passing(words)
        } else {
            Self::Retry(words)
        }
    }
}

impl From<EvaluationError> for IngestError {
    fn from(error: EvaluationError) -> Self {
        let words = error.to_string();
        match error {
            EvaluationError::Refused(_) | EvaluationError::NotJudged(_) => Self::Dropped(words),
            EvaluationError::NoRoom(_) => Self::NotItsTurn(words),
            error if error.may_pass() => Self::Passing(words),
            _ => Self::Retry(words),
        }
    }
}

impl From<PeekError> for IngestError {
    fn from(error: PeekError) -> Self {
        let words = error.to_string();
        match error {
            PeekError::Database(_) => Self::Retry(words),
            PeekError::NoRoom(_) => Self::NotItsTurn(words),
        }
    }
}

/// One kind of monitor report and how it is applied.
#[async_trait]
pub trait IngestJob: Send + Sync + std::fmt::Debug {
    /// The name of the report's job.
    fn job_name(&self) -> &'static str;
    /// Applies one report, as it was queued; a check says what it did to
    /// its monitor.
    async fn apply(&self, data: &Value) -> Result<Option<Evaluation>, IngestError>;
    /// Applies one report with queue attempt context (`is_final_attempt` is `true` on the
    /// job's last attempt before dead-lettering). Defaults to [`Self::apply`].
    async fn apply_with_context(
        &self,
        data: &Value,
        is_final_attempt: bool,
    ) -> Result<Option<Evaluation>, IngestError> {
        let _ = is_final_attempt;
        self.apply(data).await
    }
    /// Where a report waits that its sender sends once: a message. None for one that comes again
    /// by itself, as a probe's check does.
    fn waits_in(&self, data: &Value) -> Option<MessagePlace> {
        let _ = data;
        None
    }
    /// The project that a message is for, as far as that is known.
    async fn project_of(&self, data: &Value) -> Option<Uuid> {
        let _ = data;
        None
    }
    /// Judges a message that waited, by the `id` it had when it came.
    async fn judge_again(&self, data: &Value, id: &str) -> Result<Option<Evaluation>, IngestError> {
        let _ = id;
        self.apply(data).await
    }
    /// Gives up a report whose last attempt failed with `error`: says so where the people of its
    /// monitor look. A job that carries no report has none to give up. An error when the people
    /// who are to hear of it could not be told.
    async fn give_up(&self, data: &Value, error: &str) -> Result<(), JobError> {
        let _ = (data, error);
        Ok(())
    }
}

/// For how long a message that can neither be judged nor kept with those that wait stays on its
/// queue.
const KEPT_ON_ITS_QUEUE_FOR: chrono::Duration = chrono::Duration::hours(1);

/// How soon it is looked at again.
const LOOKS_AGAIN_AFTER: Duration = Duration::from_secs(10);

/// Runs a monitor report's job: a report applied or dropped completes it, one
/// that failed fails it for the worker to try again. A message whose failure
/// passes, or whose monitor has others waiting, waits with them.
#[derive(Debug)]
struct IngestJobHandler {
    job: Arc<dyn IngestJob>,
}

/// The database does not keep a message with those that wait: its job looks again later, which is
/// not one of its attempts. A failure once the job is old.
fn not_kept(ctx: &WorkerJobContext, error: &JobError) -> HandlerError {
    let reason = format!("The message could not be kept: {error}");
    let due_at = ctx.payload.get("dueAt").and_then(Value::as_str);
    let due_at = due_at.and_then(|at| DateTime::parse_from_rfc3339(at).ok());
    let is_young = due_at.is_some_and(|at| Utc::now() - at.to_utc() < KEPT_ON_ITS_QUEUE_FOR);
    if is_young {
        HandlerError::NotItsTurn {
            wait: LOOKS_AGAIN_AFTER,
            reason,
        }
    } else {
        HandlerError::Failed(reason)
    }
}

impl IngestJobHandler {
    /// Has a message, which could not be judged `failures` times, wait at its `place`.
    async fn keep(
        &self,
        place: &MessagePlace,
        data: &Value,
        failures: u64,
        ctx: &WorkerJobContext,
    ) -> Result<(), HandlerError> {
        let project = self.job.project_of(data).await;
        let kept = place.keep(data, project, failures).await;
        kept.map_err(|error| not_kept(ctx, &error))
    }
}

#[async_trait]
impl WorkerJobHandler for IngestJobHandler {
    async fn run(&self, mut ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let data = ctx.payload.get_mut("data").map(Value::take);
        let data = data.unwrap_or_default();
        let is_final_attempt = ctx.max_attempts > 0 && ctx.attempt >= ctx.max_attempts;
        let place = self.job.waits_in(&data);
        if let Some(place) = &place {
            let is_behind = place.is_behind_others().await;
            if is_behind.map_err(|error| not_kept(&ctx, &error))? {
                return self.keep(place, &data, 0, &ctx).await;
            }
        }
        let error = match self.job.apply_with_context(&data, is_final_attempt).await {
            Ok(_) => return Ok(()),
            Err(IngestError::Dropped(reason)) => {
                tracing::debug!(job = ctx.job_name, "{reason} The report was dropped.");
                return Ok(());
            }
            Err(IngestError::Passing(error)) => {
                if let Some(place) = &place {
                    tracing::warn!(
                        job = ctx.job_name,
                        "{error} The message waits, and is judged again."
                    );
                    return self.keep(place, &data, 1, &ctx).await;
                }
                error
            }
            Err(IngestError::Retry(error)) => error,
            Err(IngestError::NotItsTurn(reason)) => {
                let Some(place) = &place else {
                    return Err(HandlerError::NotItsTurn {
                        wait: ROOM_WITHIN,
                        reason,
                    });
                };
                // It did not fail, and those of its monitor that come after it wait behind it.
                return self.keep(place, &data, 0, &ctx).await;
            }
        };
        tracing::warn!(
            job = ctx.job_name,
            attempt = ctx.attempt,
            "{error} The report is tried again unless this was its last attempt."
        );
        if is_final_attempt {
            if let Err(untold) = self.job.give_up(&data, &error).await {
                tracing::error!(
                    job = ctx.job_name,
                    "Nobody could be told that the report was given up: {untold}"
                );
            }
        }
        Err(HandlerError::Failed(error))
    }
}

/// Puts each of `jobs` on the `runtime`'s job dictionary, under its job's
/// name, and has the runtime work [`QUEUE`] (where this process takes it,
/// `WORKER_QUEUES`), for the worker to run the reports queued for them: Node
/// starts its MonitorIngest worker where its processor is registered.
pub fn register(runtime: &WorkerRuntime, jobs: &[Arc<dyn IngestJob>]) {
    for job in jobs {
        runtime.dictionary().register_handler(
            job.job_name(),
            None,
            Arc::new(IngestJobHandler {
                job: Arc::clone(job),
            }),
        );
    }
    runtime.also_work(QUEUE);
}

/// How a report names a probe (`ProbeReportIdentity.readNamedProbe`).
#[derive(Debug, Clone, PartialEq, Eq)]
enum NamedProbe {
    None,
    Probe(String),
    /// Something is there, but no id can be read from it.
    Unreadable,
}

fn named_by_id(id: &str) -> NamedProbe {
    let id = id.trim().to_lowercase();
    if id.is_empty() {
        NamedProbe::None
    } else {
        NamedProbe::Probe(id)
    }
}

/// An id bare, or as JSON writes an ObjectID (`{"_type": "ObjectID", "value"}`).
fn read_named_probe(value: Option<&Value>) -> NamedProbe {
    match value {
        None | Some(Value::Null) => NamedProbe::None,
        Some(Value::String(id)) => named_by_id(id),
        Some(Value::Object(wrapped))
            if wrapped.get("_type").and_then(Value::as_str) == Some("ObjectID") =>
        {
            match wrapped.get("value") {
                Some(Value::String(id)) => named_by_id(id),
                _ => NamedProbe::Unreadable,
            }
        }
        Some(_) => NamedProbe::Unreadable,
    }
}

/// The probe that sent a queued report, as the route wrote it down: the probe
/// that authenticated. A report that does not say is refused, never guessed
/// (`ProbeReportIdentity.readSender`).
pub fn read_sender(value: Option<&Value>) -> Result<String, IngestError> {
    match read_named_probe(value) {
        NamedProbe::Probe(id) if is_uuid(&id) => Ok(id),
        _ => Err(IngestError::Dropped(
            REPORTING_PROBE_NOT_KNOWN_MESSAGE.to_string(),
        )),
    }
}

/// Holds a check to the probe that sent it: one that names another probe is
/// refused, and the sender's id is written into it, so everything after it
/// reads the sender (`ProbeReportIdentity.bindResultToSender`).
pub fn bind_result_to_sender(check: &mut Value, sender: &str) -> Result<(), IngestError> {
    let Some(check) = check.as_object_mut() else {
        return Ok(());
    };
    match read_named_probe(check.get("probeId")) {
        NamedProbe::None => {}
        NamedProbe::Probe(named) if named == sender => {}
        NamedProbe::Probe(_) | NamedProbe::Unreadable => {
            return Err(IngestError::Dropped(
                PROBE_REPORTS_ONLY_ITS_OWN_RESULTS_MESSAGE.to_string(),
            ));
        }
    }
    check.insert("probeId".to_string(), Value::String(sender.to_string()));
    Ok(())
}

/// A probe's check of a monitor (Node's `processProbeFromQueue` for a
/// `probe-response`): held to the probe that sent it, its failure texts
/// written without the URLs' secrets, and judged against its monitor.
#[derive(Debug, Clone)]
pub struct ProbeCheckJob {
    evaluator: PgMonitorEvaluator,
}

impl ProbeCheckJob {
    pub fn new(evaluator: PgMonitorEvaluator) -> Self {
        Self { evaluator }
    }
}

#[async_trait]
impl IngestJob for ProbeCheckJob {
    fn job_name(&self) -> &'static str {
        jobs::PROBE_INGEST
    }

    async fn apply(&self, data: &Value) -> Result<Option<Evaluation>, IngestError> {
        let sender = read_sender(data.get("probeId"))?;
        let mut check = data
            .get("probeMonitorResponse")
            .filter(|check| check.is_object())
            .cloned()
            .ok_or_else(|| IngestError::Dropped(PROBE_RESPONSE_NOT_FOUND_MESSAGE.to_string()))?;
        write_probe_response(&mut check);
        bind_result_to_sender(&mut check, &sender)?;
        let now = Utc::now();
        OnCallPageTiming::stamp_monitor_data_received_at(
            &mut check,
            data.get("ingestionTimestamp"),
            now,
        );
        let evaluation = self.evaluator.evaluate_probe_response(&check, now).await?;
        Ok(Some(evaluation))
    }

    async fn give_up(&self, data: &Value, error: &str) -> Result<(), JobError> {
        let check = data.get("probeMonitorResponse");
        let monitor_id = check.and_then(|check| id_in(check, "monitorId"));
        self.evaluator.give_up_check(monitor_id, error).await;
        Ok(())
    }
}
