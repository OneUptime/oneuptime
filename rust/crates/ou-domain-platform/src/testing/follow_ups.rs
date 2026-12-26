//! The jobs of what a detection, a case and a triage start, done as the server's worker does them.

use super::security_case_ai_project::TestResult;
use crate::security_case_follow_ups::register;
use ou_ai::ProjectLlm;
use ou_workers::catalog::{DomainExecutorRegistry, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use serde_json::Value;
use sqlx::PgPool;
use std::sync::Arc;

/// Does every one of them that waits in the queue, each as its last try, and answers how many
/// there were. `project_llm` says whether the project's AI may work.
///
/// # Errors
///
/// When the database refuses it, or one of them could not do its work.
pub async fn run_follow_ups(
    deps: &ExecutorDeps,
    project_llm: Option<Arc<dyn ProjectLlm>>,
) -> TestResult<usize> {
    let mut done = 0;
    while let Some(payload) = take_follow_up(&deps.pool).await? {
        try_follow_up(deps, project_llm.clone(), &payload, (1, 1)).await?;
        done += 1;
    }
    Ok(done)
}

/// Takes the first of them that waits out of the queue: its payload.
///
/// # Errors
///
/// When the database refuses it.
pub async fn take_follow_up(pool: &PgPool) -> TestResult<Option<Value>> {
    let payload = sqlx::query_scalar(
        r#"DELETE FROM "ou_jobs" WHERE "id" = (
               SELECT "id" FROM "ou_jobs"
               WHERE "status" = 'queued'
                 AND "payload"->>'jobName' IN ('SecurityCases:StartPlaybooks',
                     'SecurityCases:TriageNewCase', 'SecurityCases:FollowTriage')
               ORDER BY "id" LIMIT 1
           ) RETURNING "payload""#,
    );
    Ok(payload.fetch_optional(pool).await?)
}

/// Does the job that `payload` asks for, as the try `attempt` of `attempts`.
///
/// # Errors
///
/// What the job fails with.
pub async fn try_follow_up(
    deps: &ExecutorDeps,
    project_llm: Option<Arc<dyn ProjectLlm>>,
    payload: &Value,
    (attempt, attempts): (i32, i32),
) -> Result<JobExecutionResult, HandlerError> {
    let mut registry = DomainExecutorRegistry::ported_only();
    register(&mut registry, deps, project_llm);
    let name = payload["jobName"].as_str().unwrap_or_default();
    let jobs: Vec<&'static JobSpec> = registry.extra_jobs().to_vec();
    let spec = jobs.into_iter().find(|spec| spec.name == name);
    let spec = spec.ok_or_else(|| HandlerError::Failed(format!("{name} is no job of a case")))?;
    let ctx = WorkerJobContext::new(name, spec.queue, payload.clone(), JobDeadline::none())
        .with_attempt(attempt, attempts);
    registry.resolve(spec).execute(spec, &ctx).await
}
