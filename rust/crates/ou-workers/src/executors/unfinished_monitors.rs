//! Monitors whose create came to no end and that nobody came back to: the server stopped, or the
//! database did not answer, and the monitor was left without its probes, its owners and labels, or
//! its places on status pages and SLOs. An earlier version left them so.
//!
//! Their feed tells them: that a monitor was created is written there after its probes, owners and
//! labels. The follow-up job of a new record then does what is left, and writes that entry too, so
//! that each is found once. No channel hears of it: the monitor has been there for a while.

use super::retention::{
    read_server_log_retention, source_map_retention_days, window_of, WindowSettings,
};
use super::support::{failed, ExecutorDeps};
use crate::consumers::record_created_follow_up::creator_of;
use crate::cron::HandlerError;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::hooks::CreateBy;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::PgRow;
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_model_hooks::created_entries::records_without_created_entry;
use ou_model_hooks::record_follow_up::{job_of_create, IS_QUIET};
use serde_json::json;
use sqlx::types::Json;
use uuid::Uuid;

/// How long a create that is under way has to say that the monitor was created.
const UNDER_WAY_FOR: Duration = Duration::minutes(10);

/// The most creates one run goes on with. The next one goes on with the others.
const MOST_AT_ONCE: usize = 1_000;

/// Their jobs wait behind those of new records: an incident's pages somebody.
const AFTER_NEW_RECORDS: i32 = -10;

/// Since when the monitors' feeds hold every entry; none where there is no feed yet.
async fn feeds_begin(deps: &ExecutorDeps) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    let oldest: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT MIN("createdAt") FROM "MonitorFeed""#)
            .fetch_one(&deps.pool)
            .await?;
    let settings = WindowSettings {
        is_billing_enabled: deps.billing_enabled,
        lengths: Some(read_server_log_retention(&deps.pool).await?),
        source_map_days: source_map_retention_days(deps),
    };
    // Old entries are deleted a batch at a time: the oldest may stand where others are gone.
    let window = window_of("MonitorFeed", &settings);
    Ok(oldest.map(|oldest| {
        window.map_or(oldest, |window| {
            oldest.max(Utc::now() - Duration::days(window.days))
        })
    }))
}

/// The monitors whose create came to no end, each with its project.
pub(super) async fn unfinished_monitors(
    deps: &ExecutorDeps,
) -> Result<Vec<(Uuid, Uuid)>, sqlx::Error> {
    let Some(since) = feeds_begin(deps).await? else {
        return Ok(Vec::new());
    };
    let until = Utc::now() - UNDER_WAY_FOR;
    records_without_created_entry(&deps.pool, WorkspaceEventType::Monitor, since, until).await
}

/// Queues what is left of the creates of these monitors: of how many.
pub(super) async fn go_on_with_unfinished_monitors(
    deps: &ExecutorDeps,
) -> Result<u64, HandlerError> {
    let found = unfinished_monitors(deps).await.map_err(failed)?;
    let ids: Vec<Uuid> = found
        .into_iter()
        .map(|(_, monitor)| monitor)
        .take(MOST_AT_ONCE)
        .collect();
    if ids.is_empty() {
        return Ok(0);
    }
    let monitors: Vec<(Uuid, Uuid, Json<PgRow>)> = sqlx::query_as(
        r#"SELECT m."_id", m."projectId", jsonb_build_object(
                      'createdByUserId', m."createdByUserId",
                      'createdByActorType', m."createdByActorType",
                      'createdByActorId', m."createdByActorId"
                  )
           FROM "Monitor" m
           WHERE m."_id" = ANY($1)
             AND m."deletedAt" IS NULL"#,
    )
    .bind(&ids)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;
    let jobs: Vec<EnqueueJob> = monitors
        .into_iter()
        .filter_map(|(id, project_id, Json(row))| {
            let kind = WorkspaceEventType::Monitor;
            let record = WorkspaceRecord::new(project_id.to_string(), kind, id.to_string());
            let create_by = CreateBy::new(PgRow::new(), creator_of(&row, &record.project_id));
            let kept = job_of_create(&record, &create_by, json!({ IS_QUIET: true }))?;
            let mut job = EnqueueJob::new(kept.queue, kept.payload);
            // Said here too, so that a server of an earlier version, which would tell the
            // channels and do nothing else, leaves it alone.
            job.payload["data"][IS_QUIET] = json!(true);
            job.idempotency_key = Some(kept.idempotency_key);
            job.priority = AFTER_NEW_RECORDS;
            Some(job)
        })
        .collect();
    PgJobQueue::new(deps.pool.clone())
        .enqueue_many(&jobs)
        .await
        .map_err(failed)
}
