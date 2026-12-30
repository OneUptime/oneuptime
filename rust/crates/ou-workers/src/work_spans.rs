//! The traces of what a server does by itself: each job of a queue and each run of a timer is one of
//! its own, with how it ended and what it failed with.

use crate::cron::HandlerError;
use crate::queues::QueueName;
use ou_jobs::ClaimedJob;
use ou_runtime::app_metrics::cron::Runner;
use ou_runtime::app_metrics::worker;
use ou_runtime::own_telemetry::{note_failure, own_telemetry_collector};
use tracing::field::Empty;
use tracing::Span;

/// The span of `claimed`, a job of `queue` that runs as `job_name`. It goes back to the span that
/// queued the job (`queued_by`, its `traceparent`), and is sent when that one is. No span at all
/// while no traces are sent.
pub(crate) fn of_job(
    queue: QueueName,
    job_name: &str,
    claimed: &ClaimedJob,
    queued_by: Option<&str>,
) -> Span {
    if !own_telemetry_collector().traces_enabled() {
        return Span::none();
    }
    let queue = queue.as_str();
    let name = format!("worker.job {queue}/{job_name}");
    tracing::info_span!(
        parent: None,
        "worker.job",
        "otel.name" = name.as_str(),
        "otel.span_kind" = "consumer",
        "otel.link" = queued_by.unwrap_or_default(),
        "otel.ended" = Empty,
        "messaging.system" = worker::SYSTEM,
        "messaging.destination.name" = queue,
        "messaging.operation.name" = job_name,
        "messaging.message.id" = claimed.id.to_string().as_str(),
        "messaging.bullmq.attempts_made" = (claimed.attempts - 1).max(0),
    )
}

/// The span of one run of the timer `job_name`. No span at all while no traces are sent.
pub(crate) fn of_timer(job_name: &str) -> Span {
    if !own_telemetry_collector().traces_enabled() {
        return Span::none();
    }
    let name = format!("cron {job_name}");
    tracing::info_span!(
        parent: None,
        "cron",
        "otel.name" = name.as_str(),
        "otel.ended" = Empty,
        "cron.job" = job_name,
        "cron.runner" = Runner::Timer.as_str(),
    )
}

/// Says in the job's span what it failed with, and what caused that.
pub(crate) fn note_job_error(error: &HandlerError) {
    let error_type = match error {
        HandlerError::Timeout(_) => "TimeoutException",
        _ => "WorkerJobError",
    };
    let causes = error.causes().iter();
    let causes: Vec<String> = causes.map(|cause| format!("Caused by: {cause}")).collect();
    note_failure(error_type, error.message(), &causes.join("\n"));
}
