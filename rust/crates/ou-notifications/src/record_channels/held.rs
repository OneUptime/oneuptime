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
//!
//! What could not be done when it was asked for ([`super::owed`]) waits in the same way, in a job
//! of its own: one line for each record, which what is said of it meanwhile joins.

use ou_db_pg::workspace_messaging::{
    record_created_follow_up_key, WorkspaceMessage, WorkspaceRecord, RECORD_FOLLOW_UP_QUEUE,
};
use ou_wire::storable_json;
use serde_json::Value;
use sqlx::PgPool;

use super::message_json;
use super::owed::Owed;

/// What tells one that waits from another that says the same.
pub(crate) const WAITS_AS: &str = "waitsAs";

/// The key of the job in which what could not be done yet for a record waits.
pub(crate) fn owed_line(record: &WorkspaceRecord) -> String {
    format!(
        "workspace-posts-owed:{}:{}",
        record.event_type.as_str(),
        record.id.to_lowercase()
    )
}

/// The lines a message about a record waits in, while something in them goes before it: the
/// record's Created card first.
pub(crate) fn lines_of(record: &WorkspaceRecord) -> Vec<String> {
    let mut lines: Vec<String> = record_created_follow_up_key(record).into_iter().collect();
    lines.push(owed_line(record));
    lines
}

/// Keeps `message` behind what is to be said about its record first: its Created card, or what
/// could not be posted when it was said. It is posted in its turn then. `false` when nothing
/// waits, for the caller to post it now.
pub(crate) async fn keep(pool: &PgPool, message: &WorkspaceMessage) -> Result<bool, sqlx::Error> {
    let lines = lines_of(&message.record);
    join(pool, &lines, &message_json::to_json(message)).await
}

/// Adds `waiting` to the first of `lines` in which something waits, unless it is there already
/// ([`WAITS_AS`]). `false` when nothing waits in any.
pub(crate) async fn join(
    pool: &PgPool,
    lines: &[String],
    waiting: &Value,
) -> Result<bool, sqlx::Error> {
    let waiting = storable_json(waiting);
    let joined = sqlx::query(
        r#"WITH "line" AS (
               SELECT "id" FROM "ou_jobs"
               WHERE "queue" = $1 AND "idempotency_key" = ANY($2)
                 AND "status" IN ('queued', 'running')
                 AND COALESCE("payload"->>'isAnnounced', 'false') <> 'true'
               ORDER BY array_position($2, "idempotency_key"::text)
               LIMIT 1
               FOR UPDATE)
           UPDATE "ou_jobs" "job"
           SET "payload" = CASE
                   WHEN "job"."payload"->'held' @> jsonb_build_array(
                            jsonb_build_object($4::text, $3::jsonb->$4::text))
                   THEN "job"."payload"
                   ELSE jsonb_set("job"."payload", '{held}',
                            COALESCE("job"."payload"->'held', '[]'::jsonb)
                                || jsonb_build_array($3::jsonb)) END,
               "updated_at" = NOW()
           FROM "line"
           WHERE "job"."id" = "line"."id""#,
    )
    .bind(RECORD_FOLLOW_UP_QUEUE)
    .bind(lines)
    .bind(&*waiting)
    .bind(WAITS_AS)
    .execute(pool)
    .await?;
    Ok(joined.rows_affected() > 0)
}

/// Whether a record's Created message is still to come.
pub(crate) async fn is_waiting(
    pool: &PgPool,
    record: &WorkspaceRecord,
) -> Result<bool, sqlx::Error> {
    let Some(key) = record_created_follow_up_key(record) else {
        return Ok(false);
    };
    sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM "ou_jobs"
               WHERE "queue" = $1 AND "idempotency_key" = $2 AND "status" IN ('queued', 'running')
                 AND COALESCE("payload"->>'isAnnounced', 'false') <> 'true')"#,
    )
    .bind(RECORD_FOLLOW_UP_QUEUE)
    .bind(&key)
    .fetch_one(pool)
    .await
}

/// What a line holds next.
#[derive(Debug, PartialEq)]
pub(crate) enum Next {
    /// The first that waits, to be done; none when it cannot be read back.
    Waiting(Option<Owed>),
    /// Nothing waits, and from now on nothing does: a message about the record goes out at once.
    Nothing,
}

/// The first that waits in the job `line` names. With none, the job says that its record is
/// announced in the same statement, so no message can join a line nobody posts.
pub(crate) async fn next(pool: &PgPool, line: &str) -> Result<Next, sqlx::Error> {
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
    .bind(line)
    .fetch_optional(pool)
    .await?;
    Ok(match first.flatten() {
        Some(waiting) => {
            let first = Owed::from_json(&waiting);
            if first.is_none() {
                tracing::error!(
                    line,
                    "what waits to be posted in a chat cannot be read back"
                );
            }
            Next::Waiting(first)
        }
        None => Next::Nothing,
    })
}

/// Takes the first off its line, once it was done.
pub(crate) async fn take(pool: &PgPool, line: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "ou_jobs"
           SET "payload" = "payload" #- '{held,0}', "updated_at" = NOW()
           WHERE "queue" = $1 AND "idempotency_key" = $2 AND "status" IN ('queued', 'running')"#,
    )
    .bind(RECORD_FOLLOW_UP_QUEUE)
    .bind(line)
    .execute(pool)
    .await?;
    Ok(())
}

/// Leaves `rest` in the place of the first of its line, whose other part was done.
pub(crate) async fn leave(pool: &PgPool, line: &str, rest: &Value) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "ou_jobs"
           SET "payload" = jsonb_set("payload", '{held,0}', $3), "updated_at" = NOW()
           WHERE "queue" = $1 AND "idempotency_key" = $2 AND "status" IN ('queued', 'running')"#,
    )
    .bind(RECORD_FOLLOW_UP_QUEUE)
    .bind(line)
    .bind(&*storable_json(rest))
    .execute(pool)
    .await?;
    Ok(())
}
