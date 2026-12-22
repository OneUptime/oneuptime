//! A new record's follow-up job (Node's `RecordCreatedFollowUp`): it opens the record's Slack,
//! Microsoft Teams, Mattermost and Matrix channels, posts its Created message in them, and then
//! what was said about the record meanwhile.
//!
//! The job is queued as the record's create begins its work, so that the owners and roles the
//! create adds wait for the Created message, and is let go once that work is done. Where the
//! server stops in between, the job runs by itself after [`HELD_FOR_AT_MOST_SECONDS`].

use ou_db_pg::workspace_messaging::{
    record_created_follow_up_key, WorkspaceRecord, RECORD_FOLLOW_UP_QUEUE,
};
use ou_runtime::app_metrics::worker::{count_enqueue, Enqueued};
use serde_json::{json, Value};
use sqlx::PgPool;

/// The job's name.
pub const RECORD_CREATED_FOLLOW_UP_JOB: &str = "RecordCreatedFollowUp";

/// How long a record's create may hold its job back.
const HELD_FOR_AT_MOST_SECONDS: i32 = 45;

/// What the workers listen on for jobs that are ready.
const JOBS_AVAILABLE: &str = "ou_jobs_available";

fn payload(record: &WorkspaceRecord) -> Value {
    json!({
        "jobName": RECORD_CREATED_FOLLOW_UP_JOB,
        "data": { "recordType": record.event_type.table(), "recordId": record.id },
    })
}

/// Queues a new record's follow-up job, to run once [`let_go`] says its create is done: until its
/// Created message is out, every other message about the record waits for it.
pub async fn hold(pool: Option<&PgPool>, record: &WorkspaceRecord) {
    let (Some(pool), Some(key)) = (pool, record_created_follow_up_key(record)) else {
        return;
    };
    let queued = sqlx::query(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "idempotency_key", "available_at")
           VALUES ($1, $2, 'queued', $3, NOW() + make_interval(secs => $4))
           ON CONFLICT DO NOTHING"#,
    )
    .bind(RECORD_FOLLOW_UP_QUEUE)
    .bind(payload(record))
    .bind(&key)
    .bind(f64::from(HELD_FOR_AT_MOST_SECONDS))
    .execute(pool)
    .await;
    count_enqueue(
        RECORD_FOLLOW_UP_QUEUE,
        Enqueued::of_insert(&queued.as_ref().map(|done| done.rows_affected())),
    );
    if let Err(error) = queued {
        tracing::warn!(
            record_id = %record.id,
            error = %error,
            "a new record's follow-up job could not be queued yet"
        );
    }
}

/// Lets a new record's follow-up job run now that its create is done, queueing it if it is not.
/// `is_quiet` for one no channel hears of by itself: an alert whose grouping rule tells of its
/// episode instead.
pub async fn let_go(pool: Option<&PgPool>, record: &WorkspaceRecord, is_quiet: bool) {
    let (Some(pool), Some(key)) = (pool, record_created_follow_up_key(record)) else {
        return;
    };
    if let Err(error) = try_let_go(pool, &key, record, is_quiet).await {
        // Unit test databases built from the schema alone have no job table.
        tracing::warn!(
            record_id = %record.id,
            error = %error,
            "a new record's follow-up job could not be queued: its channels are not opened"
        );
    }
}

async fn try_let_go(
    pool: &PgPool,
    key: &str,
    record: &WorkspaceRecord,
    is_quiet: bool,
) -> Result<(), sqlx::Error> {
    let mut payload = payload(record);
    payload["data"]["isQuiet"] = json!(is_quiet);
    let held = sqlx::query(
        r#"UPDATE "ou_jobs"
           SET "available_at" = LEAST("available_at", NOW()), "updated_at" = NOW(),
               "payload" = "payload" || $3
           WHERE "queue" = $1 AND "idempotency_key" = $2 AND "status" IN ('queued', 'running')"#,
    )
    .bind(RECORD_FOLLOW_UP_QUEUE)
    .bind(key)
    .bind(&payload)
    .execute(pool)
    .await?;
    if held.rows_affected() == 0 {
        // Not held: queued now.
        let queued = sqlx::query(
            r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "idempotency_key", "available_at")
               VALUES ($1, $2, 'queued', $3, NOW())
               ON CONFLICT DO NOTHING"#,
        )
        .bind(RECORD_FOLLOW_UP_QUEUE)
        .bind(&payload)
        .bind(key)
        .execute(pool)
        .await;
        count_enqueue(
            RECORD_FOLLOW_UP_QUEUE,
            Enqueued::of_insert(&queued.as_ref().map(|done| done.rows_affected())),
        );
        queued?;
    }
    sqlx::query("SELECT pg_notify($1, $2)")
        .bind(JOBS_AVAILABLE)
        .bind(RECORD_FOLLOW_UP_QUEUE)
        .execute(pool)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::workspace_messaging::WorkspaceEventType;

    #[test]
    fn the_job_names_its_record_by_its_table() {
        let record = WorkspaceRecord::new("p", WorkspaceEventType::AlertEpisode, "AB-1");
        let key = record_created_follow_up_key(&record).unwrap_or_default();
        assert_eq!(key, "record-created-follow-up:AlertEpisode:ab-1");
        assert_eq!(
            payload(&record)["data"],
            json!({ "recordType": "AlertEpisode", "recordId": "AB-1" })
        );
    }
}
