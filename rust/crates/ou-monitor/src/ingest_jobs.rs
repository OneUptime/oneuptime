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
//! before the second and ten before the third).

use crate::evaluation_summary::OnCallPageTiming;
use crate::evaluator::{Evaluation, EvaluationError, PgMonitorEvaluator};
use crate::json::is_uuid;
use crate::url_in_text::write_probe_response;
use async_trait::async_trait;
use chrono::Utc;
use ou_jobs::EnqueueJob;
use ou_workers::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use ou_workers::queues::QueueName;
use ou_workers::WorkerRuntime;
use serde_json::{json, Value};
use std::sync::Arc;

/// The names of the monitor reports' jobs (Node's `TelemetryType`s).
pub mod jobs {
    /// A probe's check of a monitor (`{"probeId", "probeMonitorResponse"}`).
    pub const PROBE_INGEST: &str = "probe-ingest";
    /// A request for an Incoming Request monitor
    /// (`IncomingRequestIngestJobData`, [`crate::incoming_request`]).
    pub const INCOMING_REQUEST_INGEST: &str = "incoming-request-ingest";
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
    /// A failure a later attempt may not meet (the database, a write): the
    /// report is retried.
    #[error("{0}")]
    Retry(String),
}

impl From<EvaluationError> for IngestError {
    fn from(error: EvaluationError) -> Self {
        match error {
            EvaluationError::Refused(_) | EvaluationError::NotJudged(_) => {
                Self::Dropped(error.to_string())
            }
            EvaluationError::Database(_)
            | EvaluationError::Domain(_)
            | EvaluationError::Records(_)
            | EvaluationError::Locked(_) => Self::Retry(error.to_string()),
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
}

/// Runs a monitor report's job: a report applied or dropped completes it, one
/// that failed fails it for the worker to try again.
#[derive(Debug)]
struct IngestJobHandler {
    job: Arc<dyn IngestJob>,
}

#[async_trait]
impl WorkerJobHandler for IngestJobHandler {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let data = ctx.payload.get("data").cloned().unwrap_or(Value::Null);
        match self.job.apply(&data).await {
            Ok(_) => Ok(()),
            Err(IngestError::Dropped(reason)) => {
                tracing::debug!(job = ctx.job_name, "{reason} The report was dropped.");
                Ok(())
            }
            Err(IngestError::Retry(error)) => {
                tracing::warn!(
                    job = ctx.job_name,
                    attempt = ctx.attempt,
                    "{error} The report is tried again unless this was its last attempt."
                );
                Err(HandlerError::Failed(error))
            }
        }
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
}
