//! Who may approve a run's step, told that it waits (`SecurityCaseNotifications.approvalRequested`).

use super::engine::Run;
use ou_domain_platform::security_case_notifications::approval_requested_job;
use ou_domain_platform::security_data_hooks::common::enqueue;
use ou_workers::ExecutorDeps;

/// Queues telling whoever may approve the step `run` waits at, and posting the approval to the
/// case's channels (`SecurityCases:SendNotification`, which reads the step from the run). Never
/// failing: the case's page shows the step waiting whether or not anybody was told.
pub async fn tell_approvers(deps: &ExecutorDeps, run: &Run) {
    let job = approval_requested_job(run.project_id, run.case_id, run.id);
    let what = format!(
        "SecurityPlaybookEngine: nobody was told that run {} waits for approval:",
        run.id
    );
    enqueue(Some(&deps.pool), &job, &what).await;
}
