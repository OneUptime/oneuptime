//! What a job of the `Workflow` queue does for its run: its steps, the steps after its wait, or
//! nothing, as the job says and as the run's row says how far the run is.

use crate::engine::sweeper::{NOT_PICKED_UP_LINE, WORKER_STOPPED_LINE};
use crate::types::{WorkflowLogRecord, WorkflowStatus};

/// How a run's job came to the server that has it now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct RunJob {
    /// Whether it wakes a run that waits (`isResume`) or starts one. `None` on a job of an
    /// earlier release, which did not say.
    pub(crate) is_resume: Option<bool>,
    /// Whether a server had it before and stopped in the middle (the queue's `stalledCounter`).
    pub(crate) was_cut_off: bool,
}

/// What there is to do for a run when a job of it is taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RunDue {
    /// All of its steps.
    Start,
    /// The steps after its wait.
    GoOn,
    /// Nothing: it has ended, another job is at it, or it waits for another one.
    Nothing,
}

impl RunJob {
    /// What the job does for the run with the row `log`. Node's job that starts a run does not
    /// ask for the row at all; this one leaves alone a run that has ended, so that a job that
    /// comes twice does not send its messages twice.
    pub(super) fn due(self, log: Option<&WorkflowLogRecord>) -> RunDue {
        let may_start = self.is_resume != Some(true);
        let may_go_on = self.is_resume != Some(false);
        let Some(log) = log else {
            return if may_start {
                RunDue::Start
            } else {
                RunDue::GoOn
            };
        };
        match log.workflow_status {
            WorkflowStatus::Scheduled if may_start => RunDue::Start,
            WorkflowStatus::Waiting if may_go_on => RunDue::GoOn,
            // The server that was at it is gone: again from the first step, or from its wait.
            WorkflowStatus::Running if self.was_cut_off => match log.resume_data {
                Some(_) if may_go_on => RunDue::GoOn,
                None if may_start => RunDue::Start,
                _ => RunDue::Nothing,
            },
            WorkflowStatus::Error if may_start && was_given_up(log) => RunDue::Start,
            _ => RunDue::Nothing,
        }
    }
}

/// Whether the run `log` still waits for a job that starts it: none has yet, or the clean-up gave
/// it up as lost before one did.
pub(crate) fn waits_for_its_job(log: &WorkflowLogRecord) -> bool {
    let job = RunJob {
        is_resume: Some(false),
        was_cut_off: false,
    };
    job.due(Some(log)) == RunDue::Start
}

/// Whether the run did not end by itself: the clean-up gave it up as lost while its job was
/// still in the queue.
fn was_given_up(log: &WorkflowLogRecord) -> bool {
    [NOT_PICKED_UP_LINE, WORKER_STOPPED_LINE]
        .iter()
        .any(|line| log.logs.ends_with(line))
}
