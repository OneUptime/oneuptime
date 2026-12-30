//! A run that waits for somebody to approve its step, and whoever may, told that it does
//! (`SecurityCaseNotifications.approvalRequested`).

use super::engine::Run;
use super::result::RunStatus;
use ou_domain_platform::security_case_notifications::approval_requested_job;
use ou_domain_platform::security_data_hooks::common::enqueue_with;
use sqlx::PgPool;
use std::error::Error;

/// Leaves `run`, which is running, waiting for approval, and queues with it telling whoever may
/// approve the step it waits at and posting the approval to the case's channels
/// (`SecurityCases:SendNotification`, which reads the step from the run): no run waits unheard of.
/// Whether it was still running: somebody may have cancelled it.
///
/// # Errors
///
/// When either cannot be written: the run goes on running then.
pub(super) async fn leave_waiting(
    pool: &PgPool,
    run: &Run,
) -> Result<bool, Box<dyn Error + Send + Sync>> {
    let mut transaction = pool.begin().await?;
    let moved = sqlx::query(
        r#"UPDATE "SecurityPlaybookRun" SET "status" = $3, "updatedAt" = NOW()
           WHERE "_id" = $1 AND "status" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(run.id)
    .bind(RunStatus::Running.as_str())
    .bind(RunStatus::WaitingForApproval.as_str())
    .execute(&mut *transaction)
    .await?;
    let is_waiting = moved.rows_affected() > 0;
    if is_waiting {
        let notice = approval_requested_job(run.project_id, run.case_id, run.id);
        enqueue_with(&mut transaction, &notice).await?;
    }
    transaction.commit().await?;
    Ok(is_waiting)
}
