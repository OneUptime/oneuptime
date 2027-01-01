//! An Incoming Request monitor's latest request (Node's `LatestIncomingRequest`). The monitor
//! keeps it twice: as it came (`incomingMonitorRequestAsReceived`), which only the server reads,
//! to judge it again, and as the monitor's readers see it (`incomingMonitorRequest`), cut as its
//! logs are and by its switch Keep request content.
//!
//! A request that comes is written as both. A save that changes the switch has the readers' copy
//! written again, so that the switch covers the latest request at once, and not from the next on.

use async_trait::async_trait;
use ou_db_pg::writes_with_record::WritesWithRecord;
use ou_db_pg::{DbError, PgRow};
use ou_monitor_text::evidence_redaction::to_stored_check;
use ou_wire::{read_stored_json, storable_json};
use serde_json::Value;
use sqlx::{PgConnection, PgPool};
use std::borrow::Cow;
use tokio::sync::Semaphore;
use uuid::Uuid;

/// The switch: whether a monitor keeps the headers and the body of what it is sent.
pub(crate) const KEEPS_CONTENT: &str = "keepResponseContent";

/// What the monitor's evaluation said of the request. It is put into the readers' copy alone.
const EVALUATION: &str = "evaluationSummary";

/// A request of more bytes than this is large.
const LARGE_BYTES: i32 = 1024 * 1024;

/// The large request that saves write again at a time: each is held several times while it is
/// masked.
static ONE_LARGE: Semaphore = Semaphore::const_new(1);

/// Why a monitor keeps its switch when its latest request cannot be written as the new one says.
const COPY_NOT_WRITTEN: &str = "The monitor still has its old setting: its latest request could not be saved again as the new one says. Nothing was changed. Please try again.";

/// The copy of an incoming request that readers see (`MonitorRecordEvidence.toStoredLatestRequest`),
/// with credentials and personal data masked:
/// - of a monitor that keeps the content of its requests, with the headers and the body. The
///   fields that confirm an Amazon SNS or Azure Event Grid subscription stay readable.
/// - of one that does not, without them, and it says so (`isResponseContentOmitted`).
pub fn readers_copy_for(request: &Value, keeps_content: bool) -> Value {
    let monitor_type = Some("Incoming Request");
    let copy = to_stored_check(request, monitor_type, None, keeps_content, false);
    let storable = match storable_json(&copy) {
        Cow::Owned(storable) => Some(storable),
        // It is storable as it is, and may be large.
        Cow::Borrowed(_) => None,
    };
    storable.unwrap_or(copy)
}

/// Writes the readers' copy of each of `monitors`' latest request again, and answers of how many.
/// One that fails holds no other back: its next request writes its copy too.
pub async fn write_readers_copies_again(pool: &PgPool, monitors: &[Uuid]) -> usize {
    let mut written = 0;
    for monitor in monitors {
        let copy = async {
            let mut transaction = pool.begin().await?;
            let is_written = write_readers_copy_again(&mut transaction, *monitor).await?;
            transaction.commit().await?;
            Ok::<_, sqlx::Error>(is_written)
        };
        match copy.await {
            Ok(is_written) => written += usize::from(is_written),
            Err(error) => {
                tracing::error!(%error, %monitor, "the latest request of a monitor was not written again for its readers");
            }
        }
    }
    written
}

/// Writes the readers' copy of `monitor`'s latest request again, from the request as it came and
/// by the monitor's switch as it stands, and answers whether there is one. What the evaluation
/// said of the request stays in it. A request that was kept once only, before there were two of
/// it, is what came.
///
/// `connection` is in a transaction: a request that comes meanwhile waits for its end, and is
/// written over this one then.
async fn write_readers_copy_again(
    connection: &mut PgConnection,
    monitor: Uuid,
) -> Result<bool, sqlx::Error> {
    let kept: Option<(bool, String, Option<String>)> = sqlx::query_as(
        r#"SELECT "keepResponseContent",
                  COALESCE("incomingMonitorRequestAsReceived", "incomingMonitorRequest")::text,
                  ("incomingMonitorRequest" -> 'evaluationSummary')::text
           FROM "Monitor"
           WHERE "_id" = $1 AND "incomingMonitorRequest" IS NOT NULL
           FOR NO KEY UPDATE"#,
    )
    .bind(monitor)
    .fetch_optional(&mut *connection)
    .await?;
    let Some((keeps_content, request, evaluation)) = kept else {
        return Ok(false);
    };
    let read =
        |text: String| read_stored_json(&text).map_err(|error| sqlx::Error::Decode(error.into()));
    let mut copy = readers_copy_for(&read(request)?, keeps_content);
    if let (Some(copy), Some(evaluation)) = (copy.as_object_mut(), evaluation) {
        copy.insert(EVALUATION.to_string(), read(evaluation)?);
    }
    sqlx::query(
        r#"UPDATE "Monitor"
           SET "incomingMonitorRequest" = $2,
               "incomingMonitorRequestAsReceived" =
                   COALESCE("incomingMonitorRequestAsReceived", "incomingMonitorRequest")
           WHERE "_id" = $1"#,
    )
    .bind(monitor)
    .bind(copy)
    .execute(connection)
    .await?;
    Ok(true)
}

/// [`write_readers_copy_again`] for a save. It holds a connection and the monitor, so it does not
/// wait for a large request of another save.
async fn write_readers_copy_with_save(
    connection: &mut PgConnection,
    monitor: Uuid,
) -> Result<bool, sqlx::Error> {
    let length: Option<Option<i32>> = sqlx::query_scalar(
        r#"SELECT octet_length(
                      COALESCE("incomingMonitorRequestAsReceived", "incomingMonitorRequest")::text)
           FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(monitor)
    .fetch_optional(&mut *connection)
    .await?;
    let is_large = length.flatten().is_some_and(|length| length > LARGE_BYTES);
    let turn = is_large.then(|| ONE_LARGE.try_acquire()).transpose();
    let _turn = turn.map_err(|_| {
        sqlx::Error::Protocol("the large request of another monitor is being written".to_string())
    })?;
    write_readers_copy_again(connection, monitor).await
}

/// The readers' copy, written again with a save that changes the monitor's switch. A save that
/// leaves it as it stands writes nothing.
#[derive(Debug)]
pub(crate) struct ReadersCopy;

#[async_trait]
impl WritesWithRecord for ReadersCopy {
    fn columns(&self) -> &'static [&'static str] {
        &["_id", KEEPS_CONTENT]
    }

    async fn write(
        &self,
        connection: &mut PgConnection,
        before: &PgRow,
        after: &PgRow,
    ) -> Result<(), DbError> {
        if before.get(KEEPS_CONTENT) == after.get(KEEPS_CONTENT) {
            return Ok(());
        }
        let id = after.get("_id").and_then(Value::as_str);
        let Some(monitor) = id.and_then(|id| Uuid::parse_str(id).ok()) else {
            return Ok(());
        };
        let written = write_readers_copy_with_save(connection, monitor).await;
        written.map(|_| ()).map_err(|error| {
            tracing::error!(%error, %monitor, "the latest request of a monitor was not written again with its switch");
            DbError::ServiceUnavailable(COPY_NOT_WRITTEN.to_string())
        })
    }
}
