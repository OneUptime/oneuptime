//! The records a Node.js release created and stopped before it was done with: they get the steps
//! their creates had left, from what PostgreSQL holds of them.

use super::taking::NodeQueue;
use crate::consumers::record_created_follow_up::RECORD_CREATED_FOLLOW_UP_JOB;
use crate::cron::HandlerError;
use crate::executors::support::{failed, ExecutorDeps};
use crate::queue_backends::WorkerQueueBackend;
use chrono::{Duration, Utc};
use ou_db_pg::workspace_messaging::{
    record_created_follow_up_key, WorkspaceEventType, WorkspaceRecord, RECORD_FOLLOW_UP_QUEUE,
};
use ou_jobs::EnqueueJob;
use ou_model_hooks::created_entries::records_without_created_entry;
use serde_json::json;
use std::collections::HashSet;
use uuid::Uuid;

/// The kinds of records whose creates have steps left once they have answered.
const KINDS: [WorkspaceEventType; 5] = [
    WorkspaceEventType::Incident,
    WorkspaceEventType::Alert,
    WorkspaceEventType::IncidentEpisode,
    WorkspaceEventType::AlertEpisode,
    WorkspaceEventType::ScheduledMaintenance,
];

/// How far back they are looked for.
const CREATED_WITHIN: Duration = Duration::days(1);

/// How long a create that is under way has to write its first entry.
const UNDER_WAY_FOR: Duration = Duration::minutes(1);

/// Queues the follow-up job of each record of the last day whose create came to no end: how many.
/// `node_queue` is the queue its own job may still be in, which is then left to it. `seen` are the
/// records found before.
pub(super) async fn finish_creates(
    deps: &ExecutorDeps,
    queue: &dyn WorkerQueueBackend,
    node_queue: Option<NodeQueue<'_>>,
    seen: &mut HashSet<Uuid>,
) -> Result<u64, HandlerError> {
    let now = Utc::now();
    let mut jobs = Vec::new();
    for kind in KINDS {
        let found = records_without_created_entry(
            &deps.pool,
            kind,
            now - CREATED_WITHIN,
            now - UNDER_WAY_FOR,
        );
        for (project_id, id) in found.await.map_err(failed)? {
            if seen.contains(&id) {
                continue;
            }
            let table = kind.table().unwrap_or_default();
            if let Some(node_queue) = node_queue {
                let node_job = format!("record-created-follow-up-{}-{id}", table.to_lowercase());
                if node_queue.has(&node_job).await.map_err(failed)? {
                    continue;
                }
            }
            seen.insert(id);
            let record = WorkspaceRecord::new(project_id.to_string(), kind, id.to_string());
            let mut job = EnqueueJob::new(
                RECORD_FOLLOW_UP_QUEUE,
                json!({
                    "jobName": RECORD_CREATED_FOLLOW_UP_JOB,
                    "data": { "recordType": table, "recordId": id },
                }),
            );
            job.idempotency_key = record_created_follow_up_key(&record);
            jobs.push(job);
        }
    }
    queue.enqueue_all(&jobs).await.map_err(failed)
}
