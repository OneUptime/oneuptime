//! What the ClickHouse schema step found, where the Migrations page of
//! OneUptime Health lists it (`ClickhouseSchemaSync`), written as the Node
//! release's `ClickhouseSchemaSyncLog.record` writes it
//! (`Server/Utils/Database/ClickhouseSchemaSyncLog.ts`): a row each sync,
//! `Done` with what it could not do, or `Failed` with why it stopped.
//!
//! This release's ClickHouse step creates what is missing and stops at
//! anything it cannot do, so a sync that got through has no issues to list.

use crate::failure_log::describe_error;
use crate::{short_text_or, MAX_ERROR_MESSAGE_LENGTH, MAX_SHORT_TEXT_LENGTH};
use ou_config::js;
use sqlx::PgPool;
use uuid::Uuid;

/// Writes that the ClickHouse schema sync got through, or stopped with
/// `error`, once the table exists; a failure is logged, never returned.
/// Whether it was written.
pub async fn record_clickhouse_schema_sync(
    pool: &PgPool,
    app_version: &str,
    error: Option<&str>,
) -> bool {
    match write(pool, app_version, error).await {
        Ok(written) => written,
        Err(err) => {
            tracing::warn!(
                "Could not write what the ClickHouse schema sync found to ClickhouseSchemaSync, so the Migrations page cannot list it: {err}"
            );
            false
        }
    }
}

async fn write(pool: &PgPool, app_version: &str, error: Option<&str>) -> Result<bool, sqlx::Error> {
    let exists: bool =
        sqlx::query_scalar("SELECT to_regclass('\"ClickhouseSchemaSync\"') IS NOT NULL")
            .fetch_one(pool)
            .await?;
    if !exists {
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO \"ClickhouseSchemaSync\" \
           (\"_id\", \"appVersion\", \"hostName\", \"status\", \"errorMessage\", \"issues\", \"syncedAt\", \"version\", \"createdAt\", \"updatedAt\") \
         VALUES ($1, $2, $3, $4, $5, $6::jsonb, now(), 1, now(), now())",
    )
    .bind(Uuid::new_v4())
    .bind(short_text_or(app_version, MAX_SHORT_TEXT_LENGTH, "unknown"))
    .bind(js::substring(&crate::host_name(), MAX_SHORT_TEXT_LENGTH))
    .bind(if error.is_some() { "Failed" } else { "Done" })
    .bind(error.map(|error| describe_error(error, MAX_ERROR_MESSAGE_LENGTH)))
    .bind("[]")
    .execute(pool)
    .await?;
    sqlx::query(
        "DELETE FROM \"ClickhouseSchemaSync\" WHERE \"syncedAt\" < now() - interval '30 days'",
    )
    .execute(pool)
    .await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{migrated, node_fixture, TestResult};
    use serde_json::Value;

    async fn rows(pool: &PgPool) -> Result<Vec<Value>, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT row_to_json(s) FROM \"ClickhouseSchemaSync\" s ORDER BY \"syncedAt\", \"status\"",
        )
        .fetch_all(pool)
        .await
    }

    #[tokio::test]
    async fn syncs_are_recorded_as_the_node_release_records_them() -> TestResult {
        ou_testkit::trace_everything();
        let fixture = node_fixture()?;
        let node = &fixture["runs"][0]["rows"]["clickhouseSchemaSyncs"][0];
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        // One older than 30 days goes.
        sqlx::query(
            "INSERT INTO \"ClickhouseSchemaSync\" (\"_id\", \"appVersion\", \"hostName\", \"status\", \"issues\", \"syncedAt\", \"version\", \"createdAt\", \"updatedAt\") \
             VALUES ($1, 'old', 'old-host', 'Done', '[]', now() - interval '31 days', 1, now(), now())",
        )
        .bind(Uuid::new_v4())
        .execute(&pool)
        .await?;

        assert!(record_clickhouse_schema_sync(&pool, "18.8.0", None).await);
        let done = rows(&pool).await?;
        assert_eq!(done.len(), 1);
        for column in ["status", "errorMessage", "issues", "version", "appVersion"] {
            assert_eq!(done[0][column], node[column], "{column}");
        }
        assert_eq!(
            done[0]["hostName"],
            js::substring(&crate::host_name(), MAX_SHORT_TEXT_LENGTH)
        );

        assert!(
            record_clickhouse_schema_sync(&pool, "", Some("ClickHouse said password=hunter2"))
                .await
        );
        let failed = rows(&pool).await?;
        assert_eq!(failed[1]["status"], "Failed");
        assert_eq!(
            failed[1]["errorMessage"],
            "ClickHouse said password=***REDACTED***"
        );
        assert_eq!(failed[1]["appVersion"], "unknown");

        // No table yet: nothing written. A database that cannot be asked: said.
        sqlx::query("DROP TABLE \"ClickhouseSchemaSync\"")
            .execute(&pool)
            .await?;
        assert!(!record_clickhouse_schema_sync(&pool, "18.8.0", None).await);
        pool.close().await;
        assert!(!record_clickhouse_schema_sync(&pool, "18.8.0", None).await);
        Ok(())
    }
}
