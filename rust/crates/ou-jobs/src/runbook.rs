//! The queue job of a runbook's run, made here for every part of OneUptime that starts a run or
//! hands one back to the queue.

use crate::EnqueueJob;
use chrono::{DateTime, Utc};
use serde_json::json;
use std::fmt::Display;
use std::time::Duration;

/// The queue the runs of runbooks wait in.
pub const RUNBOOK_QUEUE_NAME: &str = "Runbook";

/// The name of the job that takes a run as far as it goes.
pub const RUNBOOK_EXECUTION_JOB_NAME: &str = "Runbook:Execute";

/// The job that takes the run `execution_id` on, `delay` after `queued_at`.
///
/// A run is queued from several places: when it starts, when a person acts on it, when a Runner
/// answers, for its next look at a Runner's job, and by the sweep for lost runs. All of them queue
/// the same one job: while one waits, another takes its place, at the earlier of their times;
/// while one works, another waits until it is done. So a run is never worked on twice at a time.
/// It is tried once, as what it did before it failed is not to be done again.
pub fn runbook_execution_job(
    execution_id: impl Display,
    queued_at: DateTime<Utc>,
    delay: Duration,
) -> EnqueueJob {
    let execution_id = execution_id.to_string();
    let due_at = chrono::Duration::from_std(delay)
        .ok()
        .and_then(|delay| queued_at.checked_add_signed(delay))
        .unwrap_or(queued_at);
    let mut job = EnqueueJob::new(
        RUNBOOK_QUEUE_NAME,
        json!({
            "jobName": RUNBOOK_EXECUTION_JOB_NAME,
            "isScheduledRun": false,
            "dueAt": due_at,
            "runbookExecutionId": execution_id,
            "enqueuedAt": queued_at,
            "data": {
                "runbookExecutionId": execution_id,
                "enqueuedAt": queued_at,
            },
        }),
    );
    job.waiting_dedup_key = Some(format!("runbook-execution-{execution_id}"));
    job.max_attempts = 1;
    job.delay = delay;
    job
}
