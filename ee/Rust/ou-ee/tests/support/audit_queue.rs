//! The entries of the audit log that wait in the queue, and the worker that stores them.

use ou_db_ch::ClickHouseClient;
use ou_workers::consumers::audit_log_write::store_audit_log_entries;
use serde_json::Value;
use sqlx::PgPool;

/// Stores the entries that a recorder queued since the last call, as a worker does.
pub async fn store_queued_entries(
    pool: &PgPool,
    clickhouse: &ClickHouseClient,
) -> Result<(), Box<dyn std::error::Error>> {
    let queued: Vec<Value> = sqlx::query_scalar(
        r#"WITH "taken" AS (
               DELETE FROM "ou_jobs" WHERE "queue" = 'AuditLogWrite' RETURNING "id", "payload"
           )
           SELECT "payload" FROM "taken" ORDER BY "id""#,
    )
    .fetch_all(pool)
    .await?;
    for job in &queued {
        store_audit_log_entries(clickhouse, job, 1).await?;
    }
    Ok(())
}
