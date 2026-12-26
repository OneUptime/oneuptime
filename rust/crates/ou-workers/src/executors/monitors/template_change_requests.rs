//! What others ask of a change of monitors' template (`MonitorTemplateChange`): the job that runs
//! it, and that it stops.

use super::RUN_TEMPLATE_CHANGES_JOB_NAME;
use crate::queues::QueueName;
use ou_jobs::{EnqueueJob, JobError, PgJobQueue};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

/// What a stopped change says of each monitor it did not get to (`MONITOR_NOT_REACHED_STOPPED`).
/// The dashboard translates it by these words.
pub const MONITOR_NOT_REACHED_STOPPED: &str = "The change was stopped.";

/// Queues the job that runs the change once it is its turn, unless it waits or runs already.
pub async fn queue_template_change(
    queue: &PgJobQueue,
    project_id: &str,
    change_id: &str,
) -> Result<(), JobError> {
    let mut job = EnqueueJob::new(
        QueueName::Worker.as_str(),
        json!({
            "jobName": RUN_TEMPLATE_CHANGES_JOB_NAME,
            "data": { "projectId": project_id, "monitorTemplateChangeId": change_id },
        }),
    );
    job.idempotency_key = Some(format!(
        "monitor-template-change:{}",
        change_id.trim().to_ascii_lowercase()
    ));
    queue.enqueue(&job).await?;
    Ok(())
}

/// Stops a change that is not done (`requestStop`): one that still waits at once, none of its
/// monitors reached; a running one is asked to stop before its next monitor. One statement does
/// both, so that a job that starts or ends the change at this moment is not written over.
pub async fn stop_template_change(pool: &PgPool, change_id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "MonitorTemplateChange" c SET
             "stopRequestedAt" = COALESCE(c."stopRequestedAt", now()),
             "status" = CASE c."status" WHEN 'Queued' THEN 'Stopped' ELSE c."status" END,
             "completedAt" = CASE c."status" WHEN 'Queued' THEN now() ELSE c."completedAt" END,
             "results" = CASE c."status" WHEN 'Queued' THEN jsonb_build_object(
                 'processedCount', jsonb_array_length(c."monitorIds"),
                 'lines', (SELECT COALESCE(jsonb_agg(jsonb_build_object(
                     'monitorId', id, 'outcome', 'notReached', 'reason', $2::text)), '[]'::jsonb)
                   FROM jsonb_array_elements_text(c."monitorIds") AS id))
               ELSE c."results" END,
             "progress" = CASE c."status" WHEN 'Queued' THEN c."progress" || jsonb_build_object(
                 'processed', jsonb_array_length(c."monitorIds"),
                 'notReached', jsonb_array_length(c."monitorIds"))
               ELSE c."progress" END,
             "version" = c."version" + 1, "updatedAt" = now()
           WHERE c."_id" = $1 AND c."status" IN ('Queued', 'Running')"#,
    )
    .bind(change_id)
    .bind(MONITOR_NOT_REACHED_STOPPED)
    .execute(pool)
    .await?;
    Ok(())
}
