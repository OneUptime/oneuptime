//! A record's Created card is the first thing its channels hear of it (Node's
//! `WorkspaceCreatedMessageFirst`).
//!
//! Creating a record writes entries of its own - the owners its rules add, the roles it was
//! declared with - and people act on it at once, on any server. Posted as they were made, they
//! would reach its channels before the card that says what it is. So while the record's follow-up
//! job has not posted that card, every other message about the record waits, and is posted right
//! after it, in the order it was made.
//!
//! The messages wait in the job itself, on its row in `ou_jobs`: every server sees the same ones,
//! none is lost with a server that stops, and a message is either added before the card is out or
//! finds that it is. Each is taken off once it was posted, so one a worker was posting as it
//! stopped may be posted twice, and none is left out.

use ou_db_pg::workspace_messaging::{
    record_created_follow_up_key, WorkspaceMessage, WorkspaceRecord, RECORD_FOLLOW_UP_QUEUE,
};
use serde_json::Value;
use sqlx::PgPool;

use super::message_json;

/// Keeps `message` on its record's follow-up job while the record's Created card is not out: it is
/// posted in its turn then. `false` when nothing of the record waits, for the caller to post it
/// now; also when that cannot be told, as posting out of turn is better than not at all.
pub(crate) async fn keep(pool: &PgPool, message: &WorkspaceMessage) -> bool {
    let Some(key) = record_created_follow_up_key(&message.record) else {
        return false;
    };
    let kept = sqlx::query(
        r#"UPDATE "ou_jobs"
           SET "payload" = jsonb_set("payload", '{held}',
                   COALESCE("payload"->'held', '[]'::jsonb) || jsonb_build_array($3::jsonb)),
               "updated_at" = NOW()
           WHERE "queue" = $1 AND "idempotency_key" = $2 AND "status" IN ('queued', 'running')
             AND COALESCE("payload"->>'isAnnounced', 'false') <> 'true'"#,
    )
    .bind(RECORD_FOLLOW_UP_QUEUE)
    .bind(&key)
    .bind(message_json::to_json(message))
    .execute(pool)
    .await;
    match kept {
        Ok(kept) => kept.rows_affected() > 0,
        Err(error) => {
            tracing::warn!(
                record_id = %message.record.id,
                error = %error,
                "whether a record's channels have heard of it yet could not be read; a message about it is posted now"
            );
            false
        }
    }
}

/// Whether a record's Created message is still to come. `false` when that cannot be told.
pub(crate) async fn is_waiting(pool: &PgPool, record: &WorkspaceRecord) -> bool {
    let Some(key) = record_created_follow_up_key(record) else {
        return false;
    };
    let waits: Result<bool, sqlx::Error> = sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM "ou_jobs"
               WHERE "queue" = $1 AND "idempotency_key" = $2 AND "status" IN ('queued', 'running')
                 AND COALESCE("payload"->>'isAnnounced', 'false') <> 'true')"#,
    )
    .bind(RECORD_FOLLOW_UP_QUEUE)
    .bind(&key)
    .fetch_one(pool)
    .await;
    waits.unwrap_or_else(|error| {
        tracing::warn!(
            record_id = %record.id,
            error = %error,
            "whether a record's channels have heard of it yet could not be read"
        );
        false
    })
}

/// What a record's line holds next.
#[derive(Debug, PartialEq)]
pub(crate) enum Next {
    /// The first message that waits, to be posted; none when what waits cannot be read back.
    Waiting(Option<Box<WorkspaceMessage>>),
    /// Nothing waits, and from now on nothing does: a message about the record goes out at once.
    Nothing,
}

/// The first message that waits on the record's follow-up job. With none, the job says its record
/// is announced in the same statement, so no message can join a line nobody posts.
pub(crate) async fn next(pool: &PgPool, record: &WorkspaceRecord) -> Result<Next, sqlx::Error> {
    let Some(key) = record_created_follow_up_key(record) else {
        return Ok(Next::Nothing);
    };
    let first: Option<Option<Value>> = sqlx::query_scalar(
        r#"UPDATE "ou_jobs"
           SET "payload" = CASE
                   WHEN jsonb_array_length(COALESCE("payload"->'held', '[]'::jsonb)) = 0
                   THEN ("payload" - 'held') || '{"isAnnounced": true}'::jsonb
                   ELSE "payload" END
           WHERE "queue" = $1 AND "idempotency_key" = $2 AND "status" IN ('queued', 'running')
           RETURNING "payload"->'held'->0"#,
    )
    .bind(RECORD_FOLLOW_UP_QUEUE)
    .bind(&key)
    .fetch_optional(pool)
    .await?;
    Ok(match first.flatten() {
        Some(message) => Next::Waiting(message_json::from_json(&message).map(Box::new)),
        None => Next::Nothing,
    })
}

/// Takes the first message off the record's follow-up job, once it was posted.
pub(crate) async fn take(pool: &PgPool, record: &WorkspaceRecord) -> Result<(), sqlx::Error> {
    let Some(key) = record_created_follow_up_key(record) else {
        return Ok(());
    };
    sqlx::query(
        r#"UPDATE "ou_jobs"
           SET "payload" = "payload" #- '{held,0}', "updated_at" = NOW()
           WHERE "queue" = $1 AND "idempotency_key" = $2 AND "status" IN ('queued', 'running')"#,
    )
    .bind(RECORD_FOLLOW_UP_QUEUE)
    .bind(&key)
    .execute(pool)
    .await?;
    Ok(())
}
