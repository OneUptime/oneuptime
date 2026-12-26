//! What the bytes of stored files take in memory while they are sent.

use crate::props::DbError;
use ou_runtime::answer_memory;
use sqlx::PgPool;
use uuid::Uuid;

/// How often the server has a file while it sends it: as the database gave it, as it was read from
/// that, and as the answer.
pub const COPIES_WHILE_SENT: usize = 3;

/// How many bytes the files `ids` have together. Each is as large as it was uploaded.
///
/// # Errors
/// When the database does not answer.
pub async fn size_of_files(pool: &PgPool, ids: &[Uuid]) -> Result<usize, sqlx::Error> {
    let size: i64 = sqlx::query_scalar(
        r#"SELECT COALESCE(SUM(octet_length("file")), 0)::bigint FROM "File"
           WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
    )
    .bind(ids)
    .fetch_one(pool)
    .await?;
    Ok(usize::try_from(size).unwrap_or_default())
}

/// Sees to it that the request this task answers has memory for `bytes` of files, before it reads
/// them.
///
/// # Errors
/// When other requests hold what is missing.
pub fn hold_for_files(bytes: usize) -> Result<(), DbError> {
    answer_memory::hold(bytes).map_err(|_| {
        DbError::ServiceUnavailable(
            "OneUptime is sending many large files right now. Try again in a moment.".to_string(),
        )
    })
}
