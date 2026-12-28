//! A Probe Status monitor is judged as soon as it is created, and again as soon as its probes are
//! changed (`MonitorService.onCreateSuccess`, `onUpdateSuccess`): the page it opens on says which
//! of its probes are connected, and does not wait for the round that judges it each minute. A
//! worker does that, so no save waits for it.

use ou_jobs::{EnqueueJob, JobError, PgJobQueue};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

/// The queue of what is judged of monitors. `ou-monitor` works it.
const QUEUE: &str = "MonitorIngest";

/// The job that judges one monitor on what the server itself knows, by its `kind`. `ou-monitor`
/// runs it.
pub const MONITOR_SWEEP_EVALUATION: &str = "monitor-sweep-evaluation";

/// Has a worker judge those of `monitors` that are Probe Status monitors, on the probes they name
/// by then. A failure is logged: the next round judges them.
pub async fn judge_now(pool: &PgPool, monitors: &[Uuid]) {
    if let Err(error) = queue_checks(pool, monitors).await {
        tracing::warn!(
            %error,
            "Probe Status monitors that were just saved are not judged at once. The round of the next minute judges them."
        );
    }
}

async fn queue_checks(pool: &PgPool, monitors: &[Uuid]) -> Result<(), JobError> {
    let of_probes: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT "_id", "projectId" FROM "Monitor"
           WHERE "_id" = ANY($1) AND "monitorType" = 'Probe Status'
             AND "projectId" IS NOT NULL AND "deletedAt" IS NULL"#,
    )
    .bind(monitors)
    .fetch_all(pool)
    .await?;
    let checks = of_probes.into_iter().map(|(monitor, project)| {
        let data = json!({ "kind": "probe-status", "monitorId": monitor, "projectId": project });
        let payload = json!({ "jobName": MONITOR_SWEEP_EVALUATION, "data": data });
        let mut job = EnqueueJob::new(QUEUE, payload);
        // One waits at a time, behind the one that runs: that one may have read the old probes.
        job.waiting_dedup_key = Some(format!("monitor-sweep-probe-status-{monitor}"));
        job
    });
    let checks: Vec<EnqueueJob> = checks.collect();
    PgJobQueue::new(pool.clone()).enqueue_many(&checks).await?;
    Ok(())
}
