//! The background jobs metrics of the Monitor OneUptime page, as Node's queue worker recorded
//! them for each job it ran (`instrumentedJobHandler` in QueueWorker.ts).

use std::time::Instant;

use chrono::Utc;
use ou_jobs::ClaimedJob;
use ou_runtime::app_metrics::health::{self, FaultClass};
use ou_runtime::app_metrics::worker::{self, Outcome};
use ou_runtime::own_telemetry::{note_in_span, note_success};

use crate::cron::HandlerError;
use crate::queues::QueueName;
use crate::work_spans::note_job_error;

/// One job a worker runs: running from its start, with how long it waited for a worker since
/// it could run and whether it is a retry; counted once, by how it ended, when it is dropped,
/// and its span says so too. A job an error of the queue itself left unfinished is counted as a
/// failure.
pub(crate) struct CountedJob {
    queue: &'static str,
    job: String,
    started: Instant,
    outcome: Option<Outcome>,
}

impl CountedJob {
    /// Starts counting `claimed`, taken from `queue` and run as `job_name`.
    pub(crate) fn start(queue: QueueName, job_name: &str, claimed: &ClaimedJob) -> Self {
        let queue = queue.as_str();
        let job = worker::job_name(queue, job_name);
        let attributes = [
            ("messaging.system", worker::SYSTEM),
            ("messaging.destination.name", queue),
            ("messaging.operation.name", job.as_str()),
        ];
        worker::JOB_ACTIVE.add(1.0, &attributes);
        if let Some(could_run) = claimed.available_at.or(claimed.created_at) {
            let waited_ms = (Utc::now() - could_run).num_milliseconds().max(0);
            worker::JOB_WAIT_DURATION.record(waited_ms as f64, &attributes);
        }
        if claimed.attempts > 1 {
            worker::JOB_RETRY_COUNT.add(1.0, &attributes);
        }
        Self {
            queue,
            job,
            started: Instant::now(),
            outcome: None,
        }
    }

    /// Says how the job ended: it is counted so when it is dropped.
    pub(crate) fn ended(&mut self, outcome: Outcome) {
        self.outcome = Some(outcome);
    }

    /// Says the job ended as its handler did: a success without an `error`, a timeout when it
    /// failed for its time limit, a failure when it failed otherwise.
    pub(crate) fn ended_with(&mut self, error: Option<&HandlerError>) {
        if let Some(error) = error {
            note_job_error(error);
        }
        self.ended(match error {
            None => Outcome::Success,
            Some(HandlerError::Timeout(_)) => Outcome::Timeout,
            Some(_) => Outcome::Failure,
        });
    }
}

impl Drop for CountedJob {
    fn drop(&mut self) {
        let outcome = self.outcome.unwrap_or(Outcome::Failure);
        let job = [
            ("messaging.system", worker::SYSTEM),
            ("messaging.destination.name", self.queue),
            ("messaging.operation.name", self.job.as_str()),
        ];
        let run = [
            ("messaging.system", worker::SYSTEM),
            ("messaging.destination.name", self.queue),
            ("messaging.operation.name", self.job.as_str()),
            ("outcome", outcome.as_str()),
        ];
        worker::JOB_COUNT.add(1.0, &run);
        worker::JOB_DURATION.record(self.started.elapsed().as_secs_f64() * 1000.0, &run);
        worker::JOB_ACTIVE.add(-1.0, &job);
        note_in_span("outcome", outcome.as_str());
        match outcome {
            Outcome::Failure => health::record_fault(FaultClass::CodeFault, "WorkerJobError"),
            Outcome::Timeout => {
                health::record_fault(FaultClass::Infrastructure, "TimeoutException")
            }
            Outcome::Success | Outcome::Delayed => note_success(),
        }
    }
}

/// Counts a job of `queue` its worker took back because it stopped renewing the job's lock,
/// and queued again (BullMQ's `stalled` event).
pub(crate) fn count_stalled(queue: QueueName) {
    worker::JOB_STALLED_COUNT.add(
        1.0,
        &[
            ("messaging.system", worker::SYSTEM),
            ("messaging.destination.name", queue.as_str()),
        ],
    );
}

/// Counts an error of `queue`'s worker itself, such as a lost connection to the queue
/// (BullMQ's `error` event).
pub(crate) fn count_worker_error(queue: QueueName) {
    worker::ERROR_COUNT.add(
        1.0,
        &[
            ("messaging.system", worker::SYSTEM),
            ("messaging.destination.name", queue.as_str()),
        ],
    );
    health::record_fault(FaultClass::Infrastructure, "WorkerQueueError");
}
