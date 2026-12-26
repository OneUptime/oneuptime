//! What the ClickHouse schema step found, where the Migrations page of
//! OneUptime Health lists it (`ClickhouseSchemaSync`), written as the Node
//! release's `ClickhouseSchemaSyncLog.record` writes it
//! (`Server/Utils/Database/ClickhouseSchemaSyncLog.ts`): a row each sync,
//! `Done` with what it could not do, or `Failed` with why it stopped.

use crate::failure_log::describe_error;
use crate::{short_text_or, MAX_ERROR_MESSAGE_LENGTH, MAX_SHORT_TEXT_LENGTH};
use ou_config::js;
use ou_db_ch::schema::SchemaIssue;
use ou_db_ch::ClickHouseSchemaReport;
use serde::Serialize;
use sqlx::types::Json;
use sqlx::PgPool;
use uuid::Uuid;

/// The most issues a sync keeps: the first ones (`CLICKHOUSE_SCHEMA_ISSUES_KEPT`).
const MAX_ISSUES: usize = 100;

/// The longest reason an issue keeps (`MAX_REASON_LENGTH`).
const MAX_REASON_LENGTH: usize = 2_000;

/// An issue as the page reads it.
#[derive(Debug, Serialize)]
struct ListedIssue {
    #[serde(flatten)]
    issue: SchemaIssue,
    /// The telemetry its table holds, as people know it, such as "Logs".
    telemetry: Option<&'static str>,
}

/// Writes that the ClickHouse schema sync got through, with what it could not
/// do, or stopped with an error, once the table exists; a failure is logged,
/// never returned. Whether it was written.
pub async fn record_clickhouse_schema_sync(
    pool: &PgPool,
    app_version: &str,
    synced: Result<&ClickHouseSchemaReport, &str>,
) -> bool {
    match write(pool, app_version, synced).await {
        Ok(written) => written,
        Err(err) => {
            tracing::warn!(
                "Could not write what the ClickHouse schema sync found to ClickhouseSchemaSync, so the Migrations page cannot list it: {err}"
            );
            false
        }
    }
}

async fn write(
    pool: &PgPool,
    app_version: &str,
    synced: Result<&ClickHouseSchemaReport, &str>,
) -> Result<bool, sqlx::Error> {
    let exists: bool =
        sqlx::query_scalar("SELECT to_regclass('\"ClickhouseSchemaSync\"') IS NOT NULL")
            .fetch_one(pool)
            .await?;
    if !exists {
        return Ok(false);
    }
    let (status, error, issues) = match synced {
        Ok(report) => ("Done", None, listed(&report.issues)),
        Err(error) => ("Failed", Some(error), Vec::new()),
    };
    sqlx::query(
        "INSERT INTO \"ClickhouseSchemaSync\" \
           (\"_id\", \"appVersion\", \"hostName\", \"status\", \"errorMessage\", \"issues\", \"syncedAt\", \"version\", \"createdAt\", \"updatedAt\", \"createdByActorType\") \
         VALUES ($1, $2, $3, $4, $5, $6, now(), 1, now(), now(), 'System')",
    )
    .bind(Uuid::new_v4())
    .bind(short_text_or(app_version, MAX_SHORT_TEXT_LENGTH, "unknown"))
    .bind(js::substring(&crate::host_name(), MAX_SHORT_TEXT_LENGTH))
    .bind(status)
    .bind(error.map(|error| describe_error(error, MAX_ERROR_MESSAGE_LENGTH)))
    .bind(Json(issues))
    .execute(pool)
    .await?;
    sqlx::query(
        "DELETE FROM \"ClickhouseSchemaSync\" WHERE \"syncedAt\" < now() - interval '30 days'",
    )
    .execute(pool)
    .await?;
    Ok(true)
}

fn listed(issues: &[SchemaIssue]) -> Vec<ListedIssue> {
    let kept = issues.iter().take(MAX_ISSUES).cloned();
    kept.map(|mut issue| {
        let reason = issue.reason.as_deref();
        issue.reason = reason.map(|reason| describe_error(reason, MAX_REASON_LENGTH));
        let table = ou_schema_ir::find_ch_table(&issue.table);
        ListedIssue {
            telemetry: table.map(|table| table.plural_name),
            issue,
        }
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{migrated, node_fixture, TestResult};
    use ou_db_ch::schema::SchemaIssueKind;
    use serde_json::{json, Value};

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

        let clean = ClickHouseSchemaReport::default();
        assert!(record_clickhouse_schema_sync(&pool, "18.8.0", Ok(&clean)).await);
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
            record_clickhouse_schema_sync(&pool, "", Err("ClickHouse said password=hunter2")).await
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
        assert!(!record_clickhouse_schema_sync(&pool, "18.8.0", Ok(&clean)).await);
        pool.close().await;
        assert!(!record_clickhouse_schema_sync(&pool, "18.8.0", Ok(&clean)).await);
        Ok(())
    }

    #[tokio::test]
    async fn what_a_sync_could_not_do_is_listed() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        let of_type = SchemaIssue {
            kind: SchemaIssueKind::ColumnType,
            table: "LogItemV3".to_string(),
            column: Some("body".to_string()),
            view: None,
            expected_type: Some("String".to_string()),
            actual_type: Some("LowCardinality(String)".to_string()),
            is_aggregate: false,
            reason: None,
        };
        let refused = SchemaIssue {
            kind: SchemaIssueKind::ViewFailed,
            view: Some("Its_mv".to_string()),
            reason: Some(format!(
                "password=hunter2 {}",
                "no such column ".repeat(200)
            )),
            ..of_type.clone()
        };
        let mut report = ClickHouseSchemaReport {
            issues: vec![of_type; 120],
            ..Default::default()
        };
        report.issues[1] = refused;
        assert!(record_clickhouse_schema_sync(&pool, "18.8.0", Ok(&report)).await);

        let row = &rows(&pool).await?[0];
        assert_eq!(row["status"], "Done");
        assert_eq!(row["errorMessage"], Value::Null);
        let issues = row["issues"].as_array().ok_or("a list of issues")?;
        assert_eq!(issues.len(), MAX_ISSUES);
        assert_eq!(
            issues[0],
            json!({
                "kind": "ColumnType",
                "table": "LogItemV3",
                "column": "body",
                "view": null,
                "telemetry": "Logs",
                "expectedType": "String",
                "actualType": "LowCardinality(String)",
                "isAggregate": false,
                "reason": null,
            })
        );
        let reason = issues[1]["reason"].as_str().ok_or("a reason")?;
        assert!(reason.starts_with("password=***REDACTED***"), "{reason}");
        assert_eq!(reason.len(), MAX_REASON_LENGTH);
        Ok(())
    }
}
