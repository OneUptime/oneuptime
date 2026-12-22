//! Rust ports of the 4 pure ClickHouse data migrations introduced in
//! OneUptime `17.x`:
//!
//! - `AddAmortizedAndNetCostColumnsToCloudCost`
//! - `AddAuditLogWorkflowRunAsColumns`
//! - `CopyAuditLogWorkflowRunAsGiverColumns`
//! - `MaterializeSecurityEventCreatedAtIndex`

use crate::migrations_18x::clickhouse::{escape_ch_literal, table_exists};
use crate::migrations_18x::ClickHouseMigrationContext;
use serde_json::Value;

const CLOUD_COST_BASIS_COLUMNS: &[&str] = &[
    "amortizedCost",
    "netCost",
    "amortizedCostInUsd",
    "netCostInUsd",
];

const AUDIT_LOG_WORKFLOW_RUN_AS_COLUMNS: &[&str] = &[
    "workflowRunAs",
    "workflowRunAsCustomRoleName",
    "workflowRunAsGiverUserId",
    "workflowRunAsGiverApiKeyId",
    "workflowRunAsGiverName",
];

const AUDIT_LOG_WORKFLOW_RUN_AS_GIVER_RENAMES: &[(&str, &str)] = &[
    ("workflowRunAsGivenByUserId", "workflowRunAsGiverUserId"),
    ("workflowRunAsGivenByApiKeyId", "workflowRunAsGiverApiKeyId"),
    ("workflowRunAsGivenByName", "workflowRunAsGiverName"),
];

const SECURITY_EVENT_STORAGE_TABLE: &str = "SecurityEventItemV1Local";
const SECURITY_EVENT_CREATED_AT_INDEX: &str = "idx_created_at";

/// Returns whether `column` exists on `table` in `ctx.target.database()`.
async fn column_exists(
    ctx: ClickHouseMigrationContext<'_>,
    table: &str,
    column: &str,
) -> Result<bool, String> {
    let sql = format!(
        "SELECT count() AS found FROM system.columns \
         WHERE database = '{}' AND table = '{}' AND name = '{}'",
        escape_ch_literal(ctx.target.database()),
        escape_ch_literal(table),
        escape_ch_literal(column),
    );
    let rows = ctx
        .client
        .reading_from_primary()
        .query_json_rows::<Value>(&sql)
        .await
        .map_err(|err| err.to_string())?;
    let found = rows
        .first()
        .and_then(|row| row.get("found"))
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        })
        .unwrap_or(0);
    Ok(found > 0)
}

/// Ensures every column in `columns` from the embedded ClickHouse baseline
/// exists on `tables` (idempotent `ADD COLUMN IF NOT EXISTS`).
async fn ensure_baseline_columns(
    ctx: ClickHouseMigrationContext<'_>,
    migration: &str,
    tables: &[&str],
    columns: &[&str],
) -> Result<(), String> {
    for &table in tables {
        if !table_exists(ctx, table).await? {
            tracing::info!("{migration}: {table} does not exist; nothing to add.");
            continue;
        }
        let Some(obj) = ctx.baseline.find_object(table) else {
            tracing::warn!("{migration}: baseline does not declare {table}; skipping.");
            continue;
        };
        for &column in columns {
            let Some(col_def) = obj.find_column_def(column) else {
                tracing::warn!(
                    "{migration}: baseline {table} does not declare {column}; skipping."
                );
                continue;
            };
            if column_exists(ctx, table, column).await? {
                continue;
            }
            let sql = ctx.target.render_add_column(table, col_def);
            ctx.client
                .execute_on_server(&sql)
                .await
                .map_err(|err| format!("{migration}: adding {table}.{column}: {err}"))?;
        }
    }
    Ok(())
}

/// `AddAmortizedAndNetCostColumnsToCloudCost` (`#11007`).
pub(super) async fn add_amortized_and_net_cost_columns_to_cloud_cost(
    ctx: ClickHouseMigrationContext<'_>,
) -> Result<(), String> {
    ensure_baseline_columns(
        ctx,
        "AddAmortizedAndNetCostColumnsToCloudCost",
        &["CloudCostV1Local", "CloudCostV1"],
        CLOUD_COST_BASIS_COLUMNS,
    )
    .await
}

/// `AddAuditLogWorkflowRunAsColumns` (`#9791`).
pub(super) async fn add_audit_log_workflow_run_as_columns(
    ctx: ClickHouseMigrationContext<'_>,
) -> Result<(), String> {
    ensure_baseline_columns(
        ctx,
        "AddAuditLogWorkflowRunAsColumns",
        &["AuditLogV2Local", "AuditLogV2"],
        AUDIT_LOG_WORKFLOW_RUN_AS_COLUMNS,
    )
    .await
}

/// Builds the ClickHouse `ALTER TABLE ... UPDATE` statement for
/// `CopyAuditLogWorkflowRunAsGiverColumns` (`getCopyStatement`).
pub(crate) fn copy_audit_log_giver_columns_statement(
    db: &str,
    cluster: &str,
    renames: &[(&str, &str)],
) -> String {
    let assignments = renames
        .iter()
        .map(|(from, to)| format!("{to} = coalesce({to}, {from})"))
        .collect::<Vec<_>>()
        .join(", ");
    let where_clause = renames
        .iter()
        .map(|(from, _)| format!("{from} IS NOT NULL"))
        .collect::<Vec<_>>()
        .join(" OR ");
    format!(
        "ALTER TABLE {db}.AuditLogV2Local ON CLUSTER '{cluster}' UPDATE {assignments} WHERE {where_clause}"
    )
}

/// `CopyAuditLogWorkflowRunAsGiverColumns` (`#9766`).
pub(super) async fn copy_audit_log_workflow_run_as_giver_columns(
    ctx: ClickHouseMigrationContext<'_>,
) -> Result<(), String> {
    const TABLE: &str = "AuditLogV2Local";
    if !table_exists(ctx, TABLE).await? {
        tracing::info!(
            "CopyAuditLogWorkflowRunAsGiverColumns: {TABLE} does not exist; nothing to copy."
        );
        return Ok(());
    }

    let mut present: Vec<(&str, &str)> = Vec::new();
    for &(from, to) in AUDIT_LOG_WORKFLOW_RUN_AS_GIVER_RENAMES {
        if column_exists(ctx, TABLE, from).await? {
            present.push((from, to));
        }
    }
    if present.is_empty() {
        tracing::info!(
            "CopyAuditLogWorkflowRunAsGiverColumns: {TABLE} has none of the old giver columns; nothing to copy."
        );
        return Ok(());
    }

    // Ensure target columns exist before running the UPDATE mutation.
    let targets: Vec<&str> = present.iter().map(|(_, to)| *to).collect();
    ensure_baseline_columns(
        ctx,
        "CopyAuditLogWorkflowRunAsGiverColumns",
        &[TABLE],
        &targets,
    )
    .await?;

    let sql = copy_audit_log_giver_columns_statement(
        ctx.target.database(),
        ctx.target.cluster(),
        &present,
    );
    ctx.client
        .execute_on_server_with_settings(&sql, &[("mutations_sync", "0")])
        .await
        .map_err(|err| format!("CopyAuditLogWorkflowRunAsGiverColumns: {err}"))?;
    Ok(())
}

/// `MaterializeSecurityEventCreatedAtIndex` (`#10337`).
pub(super) async fn materialize_security_event_created_at_index(
    ctx: ClickHouseMigrationContext<'_>,
) -> Result<(), String> {
    let Some(index_def) = ctx
        .baseline
        .find_object(SECURITY_EVENT_STORAGE_TABLE)
        .and_then(|obj| obj.find_skip_index(SECURITY_EVENT_CREATED_AT_INDEX))
    else {
        tracing::warn!(
            "MaterializeSecurityEventCreatedAtIndex: {SECURITY_EVENT_STORAGE_TABLE} does not declare {SECURITY_EVENT_CREATED_AT_INDEX}; skipping."
        );
        return Ok(());
    };

    if !table_exists(ctx, SECURITY_EVENT_STORAGE_TABLE).await? {
        tracing::info!(
            "MaterializeSecurityEventCreatedAtIndex: {SECURITY_EVENT_STORAGE_TABLE} does not exist; nothing to build."
        );
        return Ok(());
    }

    let add_sql = ctx
        .target
        .render_add_index(SECURITY_EVENT_STORAGE_TABLE, index_def);
    ctx.client
        .execute_on_server(&add_sql)
        .await
        .map_err(|err| format!("MaterializeSecurityEventCreatedAtIndex: {err}"))?;

    let db = ctx.target.database();
    let cluster = ctx.target.cluster();
    let mat_sql = format!(
        "ALTER TABLE {db}.{SECURITY_EVENT_STORAGE_TABLE} ON CLUSTER '{cluster}' MATERIALIZE INDEX {SECURITY_EVENT_CREATED_AT_INDEX}"
    );
    ctx.client
        .execute_on_server_with_settings(&mat_sql, &[("mutations_sync", "0")])
        .await
        .map_err(|err| format!("MaterializeSecurityEventCreatedAtIndex: {err}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_ch::ClickHouseBaseline;

    #[test]
    fn embedded_clickhouse_baseline_has_every_17x_migration_target(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let baseline = ClickHouseBaseline::embedded()?;

        for table in ["CloudCostV1Local", "CloudCostV1"] {
            let obj = baseline.find_object(table).ok_or(table)?;
            for col in CLOUD_COST_BASIS_COLUMNS {
                assert!(
                    obj.find_column_def(col).is_some(),
                    "{table}.{col} missing from ClickHouse baseline"
                );
            }
        }

        for table in ["AuditLogV2Local", "AuditLogV2"] {
            let obj = baseline.find_object(table).ok_or(table)?;
            for col in AUDIT_LOG_WORKFLOW_RUN_AS_COLUMNS {
                assert!(
                    obj.find_column_def(col).is_some(),
                    "{table}.{col} missing from ClickHouse baseline"
                );
            }
        }

        let sec = baseline
            .find_object(SECURITY_EVENT_STORAGE_TABLE)
            .ok_or(SECURITY_EVENT_STORAGE_TABLE)?;
        assert!(sec
            .find_skip_index(SECURITY_EVENT_CREATED_AT_INDEX)
            .is_some());
        Ok(())
    }

    #[test]
    fn copy_audit_log_giver_statement_matches_node_shape() {
        let sql = copy_audit_log_giver_columns_statement(
            "oneuptime",
            "oneuptime",
            AUDIT_LOG_WORKFLOW_RUN_AS_GIVER_RENAMES,
        );
        assert_eq!(
            sql,
            "ALTER TABLE oneuptime.AuditLogV2Local ON CLUSTER 'oneuptime' UPDATE \
             workflowRunAsGiverUserId = coalesce(workflowRunAsGiverUserId, workflowRunAsGivenByUserId), \
             workflowRunAsGiverApiKeyId = coalesce(workflowRunAsGiverApiKeyId, workflowRunAsGivenByApiKeyId), \
             workflowRunAsGiverName = coalesce(workflowRunAsGiverName, workflowRunAsGivenByName) \
             WHERE workflowRunAsGivenByUserId IS NOT NULL OR workflowRunAsGivenByApiKeyId IS NOT NULL OR workflowRunAsGivenByName IS NOT NULL"
        );
    }
}
