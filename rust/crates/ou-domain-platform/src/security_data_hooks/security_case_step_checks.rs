//! A case's steps checked at once, as Node's `SecurityCaseStepChecks.requestCheck` asks for
//! it: the case's next check moved to now - an open case's only - and a job queued to check its
//! steps a moment later, the jobs of one case coalesced. Never failing: what could not be
//! asked for is logged, and the case's next scheduled check reaches it.

use super::common::{enqueue, now, worker_job};
use serde_json::json;
use sqlx::PgPool;
use std::time::Duration;

/// The job that checks a case's steps at once (`SECURITY_CASE_STEP_CHECK_JOB`).
pub const SECURITY_CASE_STEP_CHECK_JOB: &str = "SecurityCases:CheckResponseStepsNow";

/// How long a change waits for the changes around it before its case is checked
/// (`SECURITY_CASE_STEP_CHECK_DELAY_MS`).
pub const SECURITY_CASE_STEP_CHECK_DELAY: Duration = Duration::from_secs(5);

/// Asks for the steps of the case `security_case_id` of `project_id` to be checked at once,
/// on `postgres`: the database the case and the worker queue are in (`requestCheck`).
pub async fn request_check(postgres: Option<&PgPool>, project_id: &str, security_case_id: &str) {
    let what = format!(
        "SecurityCaseStepChecks: could not ask for case {security_case_id}'s steps to be checked:"
    );
    let Some(pool) = postgres else {
        tracing::error!("{what} the database is not reachable from this process");
        return;
    };
    // `updateColumnsByIdWithoutHooks`, of an open case of the project: no hooks, and
    // `updatedAt` left as it is.
    let moved = sqlx::query(
        r#"UPDATE "SecurityCase" SET "nextStepCheckAt" = $1 WHERE "_id" = $2::uuid AND "projectId" IS NOT DISTINCT FROM $3::uuid AND "closedAt" IS NULL"#,
    )
    .bind(now())
    .bind(security_case_id)
    .bind(project_id)
    .execute(pool)
    .await;
    if let Err(error) = moved {
        tracing::error!(error = %error, "{what}");
        return;
    }
    let job = worker_job(
        SECURITY_CASE_STEP_CHECK_JOB,
        json!({ "projectId": project_id, "securityCaseId": security_case_id }),
        SECURITY_CASE_STEP_CHECK_DELAY,
        Some(format!("security-case-step-check-{security_case_id}")),
    );
    enqueue(Some(pool), &job, &what).await;
}
