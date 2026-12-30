//! `Workflow:TimeoutJobs` cursor-paginated stuck/zombie sweeper.

use crate::engine::{BoxFuture, WorkflowStore};
use crate::run_queue::run_log_time;
use crate::types::{WorkflowError, WorkflowStatus, DEFAULT_WORKFLOW_TIMEOUT_MS};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Default batch size for cursor-paginated `Workflow:TimeoutJobs` sweeps.
pub const TIMEOUT_SWEEPER_BATCH_SIZE: usize = 500;
/// Grace period for `Scheduled` runs before timing out (`5 minutes`).
pub const SCHEDULED_TIMEOUT_SECS: i64 = 5 * 60;
/// Grace period past `resumeAt` for `Waiting` runs before timing out (`10 minutes`, as Node's
/// `Workflow:TimeoutJobs`).
pub const WAITING_TIMEOUT_SECS: i64 = 10 * 60;
/// Minimum stale threshold for `Running` zombie runs (`10 minutes`).
pub const MIN_RUNNING_STALE_TIMEOUT_MS: u64 = 10 * 60 * 1000;

/// The last line of a run whose job was not taken in time.
pub(super) const NOT_PICKED_UP_LINE: &str =
    "Workflow was not picked up by the runner and has timed out.";
/// The last line of a run whose worker stopped in the middle.
pub(super) const WORKER_STOPPED_LINE: &str =
    "Workflow execution timed out because the worker stopped before completing it.";

/// Computes the stale threshold for `Running` workflows: `max(2 * workflow_timeout_ms, 10m)`.
pub fn running_workflow_stale_threshold_ms(workflow_timeout_ms: u64) -> u64 {
    workflow_timeout_ms
        .saturating_mul(2)
        .max(MIN_RUNNING_STALE_TIMEOUT_MS)
}

/// Summary returned by one sweep of [`TimeoutJobsSweeper`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimeoutSweepReport {
    /// Count of `Scheduled` runs timed out (`createdAt < now - 5m`).
    pub scheduled_timed_out: usize,
    /// Count of `Waiting` runs timed out (`resumeAt < now - 10m`).
    pub waiting_timed_out: usize,
    /// Count of `Running` zombie runs timed out (`updatedAt < now - max(2*timeout, 10m)`).
    pub running_timed_out: usize,
}

/// Cursor-paginated sweeper implementing `Workflow:TimeoutJobs` (batch 500, atomic
/// conditional updates without selecting `logs` TEXT blobs).
#[derive(Debug, Clone)]
pub struct TimeoutJobsSweeper {
    /// Configured `WorkflowTimeoutInMs` (default 120s).
    pub workflow_timeout_ms: u64,
    /// Batch size per cursor page (default 500).
    pub batch_size: usize,
    /// Grace seconds for `Scheduled` runs (default 5m).
    pub scheduled_grace_secs: i64,
    /// Grace seconds past `resumeAt` for `Waiting` runs (default 10m).
    pub waiting_grace_secs: i64,
}

impl Default for TimeoutJobsSweeper {
    fn default() -> Self {
        Self {
            workflow_timeout_ms: DEFAULT_WORKFLOW_TIMEOUT_MS,
            batch_size: TIMEOUT_SWEEPER_BATCH_SIZE,
            scheduled_grace_secs: SCHEDULED_TIMEOUT_SECS,
            waiting_grace_secs: WAITING_TIMEOUT_SECS,
        }
    }
}

impl TimeoutJobsSweeper {
    /// Runs one full cursor-paginated sweep across `Scheduled`, `Waiting`, and `Running`.
    pub fn run_once<'a>(
        &'a self,
        store: &'a dyn WorkflowStore,
        now: DateTime<Utc>,
    ) -> BoxFuture<'a, Result<TimeoutSweepReport, WorkflowError>> {
        Box::pin(self.sweep(store, now))
    }

    async fn sweep(
        &self,
        store: &dyn WorkflowStore,
        now: DateTime<Utc>,
    ) -> Result<TimeoutSweepReport, WorkflowError> {
        let mut report = TimeoutSweepReport::default();

        // 1. Scheduled > 5m past createdAt
        let scheduled_cutoff = now - chrono::Duration::seconds(self.scheduled_grace_secs);
        report.scheduled_timed_out = self
            .sweep_status(
                store,
                WorkflowStatus::Scheduled,
                scheduled_cutoff,
                false,
                NOT_PICKED_UP_LINE,
                now,
            )
            .await?;

        // 2. Waiting > 10m past resumeAt (clears resume state)
        let waiting_cutoff = now - chrono::Duration::seconds(self.waiting_grace_secs);
        report.waiting_timed_out = self
            .sweep_status(
                store,
                WorkflowStatus::Waiting,
                waiting_cutoff,
                true,
                "Workflow was waiting to resume but the resume job was not picked up in time. Marking as failed.",
                now,
            )
            .await?;

        // 3. Running > max(2 * WorkflowTimeoutInMs, 10m) past updatedAt (NEVER startedAt!)
        let running_stale_ms = running_workflow_stale_threshold_ms(self.workflow_timeout_ms);
        let running_cutoff = now - chrono::Duration::milliseconds(running_stale_ms as i64);
        report.running_timed_out = self
            .sweep_status(
                store,
                WorkflowStatus::Running,
                running_cutoff,
                true,
                WORKER_STOPPED_LINE,
                now,
            )
            .await?;

        Ok(report)
    }

    async fn sweep_status(
        &self,
        store: &dyn WorkflowStore,
        status: WorkflowStatus,
        cutoff: DateTime<Utc>,
        clear_resume_state: bool,
        log_line: &str,
        now: DateTime<Utc>,
    ) -> Result<usize, WorkflowError> {
        let log_line = format!("{}: {log_line}", run_log_time(now));
        let mut count = 0usize;
        let mut cursor: Option<String> = None;
        let page_size = self.batch_size.max(1);

        loop {
            let ids = store
                .find_stuck_log_ids(status, cutoff, cursor.as_deref(), page_size)
                .await?;
            if ids.is_empty() {
                break;
            }
            let page_len = ids.len();
            let last_id = ids.last().cloned();
            for id in ids {
                if store
                    .mark_timed_out_atomic(&id, status, &log_line, clear_resume_state, now)
                    .await?
                {
                    count += 1;
                }
            }
            if page_len < page_size {
                break;
            }
            cursor = last_id;
        }
        Ok(count)
    }
}
