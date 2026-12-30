//! Whose run a free worker takes next (`InvestigationQueue.getJobPriority`). Projects take turns:
//! the next run is the one with the fewest runs of its project and its kind at work or waiting
//! ahead of it. The investigations of incidents, those of alerts, the fixes and the rest are each a
//! kind of their own, so a storm of alerts in one project holds back neither another project nor
//! the project's own incidents. Background work starts after every investigation of an incident or
//! an alert.
//!
//! A run moves up as those ahead of it end: a project whose runs wait always has one that is next
//! in turn, and its own runs start in the order they came.

use ou_jobs::EnqueueJob;
use serde_json::json;
use sqlx::{AssertSqlSafe, PgPool};
use uuid::Uuid;

use super::{QueuedAiRun, QUEUED_RUN_TYPES};
use crate::remediation::enqueue_job;

/// The queue whose jobs work the runs. The job with the highest priority is taken first, and of
/// those with the same the one that waits longest, so a turn is a priority of 0 or less.
const QUEUE: &str = "AIInvestigation";
/// The turn of the first background run (`BACKGROUND_RUN_JOB_PRIORITY`): after those of the
/// investigations of incidents and alerts, which are told apart up to as many runs ahead
/// (`RUN_JOB_PRIORITY_SPAN`).
const FIRST_BACKGROUND_TURN: i32 = 1000;

/// The key of the job of `"AIRun" run` in SQL, as [`job_key`] writes it.
const JOB_KEY: &str = r#"'ai-investigation:' || run."_id"::text
    || CASE WHEN run."attemptCount" > 0 THEN ':' || run."attemptCount"::text ELSE '' END"#;

/// The key of the job that works `run` next. The job of its last claim may still be at work, on a
/// server that shuts down, so each claim has a job of its own.
fn job_key(run: &QueuedAiRun) -> String {
    let claims = match run.claims {
        ..=0 => String::new(),
        claims => format!(":{claims}"),
    };
    format!("ai-investigation:{}{claims}", run.id)
}

/// Whether a job of `"AIRun" run` waits for a worker or is at work, as a condition in SQL.
pub(super) fn has_job() -> String {
    format!(
        r#"EXISTS (SELECT 1 FROM "ou_jobs" job
                    WHERE job."queue" = '{QUEUE}' AND job."status" IN ('queued', 'running')
                      AND job."idempotency_key" = {JOB_KEY})"#
    )
}

/// Sends `run` to the workers (`sendToWorkers`), to be taken at its turn. One whose job is still
/// waiting is not sent twice, and a run is claimed by one worker however often it is sent.
pub async fn send_to_workers(pool: &PgPool, run: &QueuedAiRun) -> Result<(), String> {
    let first_of_its_kind = if run.is_background() {
        -FIRST_BACKGROUND_TURN
    } else {
        0
    };
    let priority = match take_turns(pool, Some(run.project_id), Some(run.id)).await {
        Ok(priority) => priority.unwrap_or(first_of_its_kind),
        Err(error) => {
            tracing::error!(run_id = %run.id, "AI: could not count the runs ahead of a run in its project; it is sent as the first of its kind: {error}");
            first_of_its_kind
        }
    };
    let mut job = EnqueueJob::new(
        QUEUE,
        json!({
            "jobName": "RunAIInvestigation",
            "runId": run.id.to_string(),
            "aiRunId": run.id.to_string(),
            "projectId": run.project_id.to_string(),
            "runType": run.run_type,
        }),
    );
    job.idempotency_key = Some(job_key(run));
    job.max_attempts = 1;
    job.priority = priority;
    enqueue_job(pool, &job).await
}

/// Moves the runs of `project_id` that wait for a worker up to the turns they have by now, or those
/// of every project: once a run of theirs is over, and every minute.
pub async fn move_up(pool: &PgPool, project_id: Option<Uuid>) {
    if let Err(error) = take_turns(pool, project_id, None).await {
        tracing::error!("AI: could not move the runs that wait up in the queue: {error}");
    }
}

/// Brings the priorities of the jobs that wait up to date, those of `project_id` or of every
/// project, and answers what that of the run `run_id` is to be. A job that a worker takes at this
/// moment is left alone.
async fn take_turns(
    pool: &PgPool,
    project_id: Option<Uuid>,
    run_id: Option<Uuid>,
) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar(AssertSqlSafe(format!(
        r#"WITH "active" AS (
               SELECT run."_id", run."projectId", run."createdAt", {JOB_KEY} AS "key",
                      run."status" = 'Running' AS "isRunning",
                      (run."triggeredByAiInsightId" IS NOT NULL
                          OR run."triggeredBySecurityCaseId" IS NOT NULL
                          OR run."runType" IN ('RemediationPlan', 'RemediationExecution')
                      ) AS "isBackground",
                      CASE WHEN run."runType" IN ('RemediationPlan', 'RemediationExecution')
                               THEN 'fix'
                           WHEN run."triggeredByIncidentId" IS NOT NULL THEN 'incident'
                           WHEN run."triggeredByAlertId" IS NOT NULL THEN 'alert'
                           ELSE 'other'
                      END AS "kind"
                 FROM "AIRun" run
                WHERE run."status" IN ('Queued', 'Running') AND run."runType" = ANY($1)
                  AND run."deletedAt" IS NULL AND ($2::uuid IS NULL OR run."projectId" = $2)
           ), "turn" AS (
               SELECT "_id", "key",
                      -(CASE WHEN "isBackground" THEN $4::int4 ELSE 0 END
                          + LEAST($4::int4, ROW_NUMBER() OVER (
                                PARTITION BY "projectId", "isBackground", "kind"
                                ORDER BY "isRunning" DESC, "createdAt", "_id")) - 1
                      )::int4 AS "priority"
                 FROM "active"
           ), "moved" AS (
               SELECT job."id", "turn"."priority"
                 FROM "ou_jobs" job JOIN "turn" ON "turn"."key" = job."idempotency_key"
                WHERE job."queue" = $5 AND job."status" = 'queued'
                  AND job."priority" <> "turn"."priority"
                ORDER BY job."id"
                  FOR UPDATE OF job SKIP LOCKED
           ), "written" AS (
               UPDATE "ou_jobs" job SET "priority" = "moved"."priority", "updated_at" = now()
                 FROM "moved" WHERE job."id" = "moved"."id"
           )
           SELECT "priority" FROM "turn" WHERE "_id" = $3"#
    )))
    .bind(&QUEUED_RUN_TYPES[..])
    .bind(project_id)
    .bind(run_id)
    .bind(FIRST_BACKGROUND_TURN)
    .bind(QUEUE)
    .fetch_optional(pool)
    .await
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::{job_key, QueuedAiRun};

    #[test]
    fn a_run_has_a_job_of_its_own_for_each_time_it_is_claimed() {
        let run = QueuedAiRun {
            id: Uuid::nil(),
            ..QueuedAiRun::default()
        };
        assert_eq!(
            job_key(&run),
            "ai-investigation:00000000-0000-0000-0000-000000000000"
        );
        let again = QueuedAiRun { claims: 2, ..run };
        assert_eq!(
            job_key(&again),
            "ai-investigation:00000000-0000-0000-0000-000000000000:2"
        );
    }
}
