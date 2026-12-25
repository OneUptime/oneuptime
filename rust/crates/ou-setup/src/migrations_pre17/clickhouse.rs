//! Rust ports of all 17 active pre-17.0.0 ClickHouse (and PG+ClickHouse) data
//! migrations:
//!
//! - `DropPreclusteredAnalyticsBackupTables` (`#87`)
//! - `ConvertAnalyticsTablesToCluster` (`#90`)
//! - `AddMetricEntityMinuteAggregateMaterializedViews` (`#91`)
//! - `MigrateMetricAggregatesToStrictSchema` (`#93`)
//! - `BackfillAuditLogRootResource` (`#112`)
//! - `RepairGoogleSecOpsDetectionSeverity` (`#113`)
//! - `DropTtlOnlyDropPartsFromMixedRetentionTables` (`#120`)
//! - `RoundTtlToDayOnMixedRetentionTables` (`#121`)
//! - `MaterializeAttributeValuesIndex` (`#137`)
//! - `AddIsEntrySpanToSpanTable` (`#154`)
//! - `RedactPersonalDataInProductAnalyticsPages` (`#175`)
//! - `ReadHashRoutesInProductAnalyticsEntryPages` (`#176`)
//! - `ScrubProductAnalyticsAddresses` (`#177`)
//! - `ScrubSessionReplayAddresses` (`#178`)
//! - `BackfillTelemetryMilestonesFromClickhouse` (`#194`)
//! - `ReadWebAppVersionsInProductAnalyticsSessions` (`#196`)
//! - `KeepProductAnalyticsForTheLongestRetention` (`#197`)

use crate::error_text;
use crate::migrations_18x::clickhouse::{
    escape_ch_literal, get_column_default, normalize_expression, table_exists,
};
use crate::migrations_18x::ClickHouseMigrationContext;
use crate::migrations_pre17::url_scrubber_sql::{
    address_has_identifier_sql, has_identifier_segment_sql, map_has_unscrubbed_address_sql,
    redacted_address_sql, redacted_path_sql, scrubbed_address_sql, scrubbed_map_sql,
};
use chrono::{DateTime, Utc};
use ou_db_ch::schema::ObjectKind;
use ou_db_ch::ClickHouseError;
use ou_db_pg::milestones::ActivationMilestone;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::{Duration, Instant};
use uuid::Uuid;

const MIXED_RETENTION_TABLES: &[&str] = &[
    "MetricItemV3Local",
    "MetricItemAggMV1mLocal",
    "LogItemV3Local",
];

const ATTRIBUTE_VALUES_INDEX_TABLES: &[&str] = &["LogItemV3Local", "SpanItemV3Local"];

const PRODUCT_ANALYTICS_RETENTION_TABLES: &[&str] = &[
    "RumProductAnalyticsSessionV1Local",
    "RumProductAnalyticsUserV1Local",
    "RumProductAnalyticsEventV1Local",
];

struct EntityAggTarget {
    dist_table: &'static str,
    local_table: &'static str,
    mv_name: &'static str,
    entity_col: &'static str,
}

const ENTITY_AGG_TARGETS: &[EntityAggTarget] = &[
    EntityAggTarget {
        dist_table: "MetricItemAggMV1mByService",
        local_table: "MetricItemAggMV1mByServiceLocal",
        mv_name: "MetricItemAggMV1mByService_mv",
        entity_col: "serviceEntityKey",
    },
    EntityAggTarget {
        dist_table: "MetricItemAggMV1mByK8sCluster",
        local_table: "MetricItemAggMV1mByK8sClusterLocal",
        mv_name: "MetricItemAggMV1mByK8sCluster_mv",
        entity_col: "k8sClusterEntityKey",
    },
    EntityAggTarget {
        dist_table: "MetricItemAggMV1mByContainer",
        local_table: "MetricItemAggMV1mByContainerLocal",
        mv_name: "MetricItemAggMV1mByContainer_mv",
        entity_col: "containerEntityKey",
    },
];

struct StrictMetricAggTarget {
    dist_table: &'static str,
    local_table: &'static str,
    mv_name: &'static str,
    has_retention_date: bool,
}

const STRICT_METRIC_AGG_TARGETS: &[StrictMetricAggTarget] = &[
    StrictMetricAggTarget {
        dist_table: "MetricItemAggMV1m",
        local_table: "MetricItemAggMV1mLocal",
        mv_name: "MetricItemAggMV1m_mv",
        has_retention_date: true,
    },
    StrictMetricAggTarget {
        dist_table: "MetricItemAggMV1mByHostV2",
        local_table: "MetricItemAggMV1mByHostV2Local",
        mv_name: "MetricItemAggMV1mByHostV2_mv",
        has_retention_date: true,
    },
    StrictMetricAggTarget {
        dist_table: "MetricItemAggMV1mByService",
        local_table: "MetricItemAggMV1mByServiceLocal",
        mv_name: "MetricItemAggMV1mByService_mv",
        has_retention_date: true,
    },
    StrictMetricAggTarget {
        dist_table: "MetricItemAggMV1mByK8sCluster",
        local_table: "MetricItemAggMV1mByK8sClusterLocal",
        mv_name: "MetricItemAggMV1mByK8sCluster_mv",
        has_retention_date: true,
    },
    StrictMetricAggTarget {
        dist_table: "MetricItemAggMV1mByContainer",
        local_table: "MetricItemAggMV1mByContainerLocal",
        mv_name: "MetricItemAggMV1mByContainer_mv",
        has_retention_date: true,
    },
    StrictMetricAggTarget {
        dist_table: "MetricBaselineHourly",
        local_table: "MetricBaselineHourlyLocal",
        mv_name: "MetricBaselineHourly_mv",
        has_retention_date: false,
    },
];

/// Runs one of the 17 active pre-17.0.0 ClickHouse (or PG+CH) data migrations,
/// returning `None` if `name` is not handled here.
pub(super) async fn run_pre17_clickhouse_migration(
    name: &str,
    pool: &PgPool,
    ctx: ClickHouseMigrationContext<'_>,
) -> Option<Result<(), String>> {
    match name {
        "DropPreclusteredAnalyticsBackupTables" => {
            Some(drop_preclustered_analytics_backup_tables(ctx).await)
        }
        "ConvertAnalyticsTablesToCluster" => Some(convert_analytics_tables_to_cluster(ctx).await),
        "AddMetricEntityMinuteAggregateMaterializedViews" => {
            Some(add_metric_entity_minute_aggregate_materialized_views(ctx).await)
        }
        "MigrateMetricAggregatesToStrictSchema" => {
            Some(migrate_metric_aggregates_to_strict_schema(ctx).await)
        }
        "BackfillAuditLogRootResource" => Some(backfill_audit_log_root_resource(ctx).await),
        "RepairGoogleSecOpsDetectionSeverity" => {
            Some(repair_google_secops_detection_severity(ctx).await)
        }
        "DropTtlOnlyDropPartsFromMixedRetentionTables" => {
            Some(drop_ttl_only_drop_parts_from_mixed_retention_tables(ctx).await)
        }
        "RoundTtlToDayOnMixedRetentionTables" => {
            Some(round_ttl_to_day_on_mixed_retention_tables(ctx).await)
        }
        "MaterializeAttributeValuesIndex" => Some(materialize_attribute_values_index(ctx).await),
        "AddIsEntrySpanToSpanTable" => Some(add_is_entry_span_to_span_table(ctx).await),
        "RedactPersonalDataInProductAnalyticsPages" => {
            Some(redact_personal_data_in_product_analytics_pages(ctx).await)
        }
        "ReadHashRoutesInProductAnalyticsEntryPages" => Some(
            modify_product_analytics_session_mv_query(
                ctx,
                "ReadHashRoutesInProductAnalyticsEntryPages",
            )
            .await,
        ),
        "ScrubProductAnalyticsAddresses" => Some(scrub_product_analytics_addresses(ctx).await),
        "ScrubSessionReplayAddresses" => Some(scrub_session_replay_addresses(ctx).await),
        "BackfillTelemetryMilestonesFromClickhouse" => {
            Some(backfill_telemetry_milestones_from_clickhouse(pool, ctx).await)
        }
        "ReadWebAppVersionsInProductAnalyticsSessions" => Some(
            modify_product_analytics_session_mv_query(
                ctx,
                "ReadWebAppVersionsInProductAnalyticsSessions",
            )
            .await,
        ),
        "KeepProductAnalyticsForTheLongestRetention" => {
            Some(keep_product_analytics_for_the_longest_retention(ctx).await)
        }
        _ => None,
    }
}

fn is_valid_preclustered_table_name(name: &str) -> bool {
    let Some(stem) = name.strip_suffix("_preclustered") else {
        return false;
    };
    !stem.is_empty() && stem.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

async fn column_types(
    ctx: ClickHouseMigrationContext<'_>,
    table: &str,
) -> Result<BTreeMap<String, String>, String> {
    let sql = format!(
        "SELECT name, type FROM system.columns WHERE database = '{}' AND table = '{}'",
        escape_ch_literal(ctx.target.database()),
        escape_ch_literal(table),
    );
    let rows = ctx
        .client
        .reading_from_primary()
        .query_json_rows::<Value>(&sql)
        .await
        .map_err(|err| err.to_string())?;
    let mut map = BTreeMap::new();
    for row in rows {
        let Some(name) = row.get("name").and_then(Value::as_str) else {
            continue;
        };
        let Some(ty) = row.get("type").and_then(Value::as_str) else {
            continue;
        };
        map.insert(name.to_string(), ty.to_string());
    }
    Ok(map)
}

async fn get_create_table_query(
    ctx: ClickHouseMigrationContext<'_>,
    table: &str,
) -> Result<Option<String>, String> {
    let sql = format!(
        "SELECT create_table_query FROM system.tables \
         WHERE database = '{}' AND name = '{}' LIMIT 1",
        escape_ch_literal(ctx.target.database()),
        escape_ch_literal(table),
    );
    let rows = ctx
        .client
        .reading_from_primary()
        .query_json_rows::<Value>(&sql)
        .await
        .map_err(|err| err.to_string())?;
    Ok(rows
        .first()
        .and_then(|row| row.get("create_table_query"))
        .and_then(Value::as_str)
        .map(str::to_string))
}

fn normalize_type(ty: &str) -> String {
    ty.chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn extract_state_tokens(sql: &str) -> BTreeSet<String> {
    let bytes = sql.as_bytes();
    let mut out = BTreeSet::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let ident = &sql[start..i];
            if ident.ends_with("State") && bytes.get(i) == Some(&b'(') {
                out.insert(ident.to_ascii_lowercase());
            }
        } else {
            i += 1;
        }
    }
    out
}

fn extract_to_target_table(statement: &str) -> Option<&str> {
    let marker = " TO __OU_DATABASE__.";
    let pos = statement.find(marker)?;
    let rest = &statement[pos + marker.len()..];
    let end = rest
        .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .unwrap_or(rest.len());
    let name = &rest[..end];
    (!name.is_empty()).then_some(name)
}

fn extract_from_source_table(statement: &str) -> Option<&str> {
    let marker = "FROM __OU_DATABASE__.";
    let pos = statement.find(marker)?;
    let rest = &statement[pos + marker.len()..];
    let end = rest
        .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .unwrap_or(rest.len());
    let name = &rest[..end];
    (!name.is_empty()).then_some(name)
}

// ============================================================================
// 1. DropPreclusteredAnalyticsBackupTables (#87)
// ============================================================================

async fn drop_preclustered_analytics_backup_tables(
    ctx: ClickHouseMigrationContext<'_>,
) -> Result<(), String> {
    let db = ctx.target.database();
    let cluster = ctx.target.cluster();
    let list_sql = format!(
        "SELECT name FROM system.tables WHERE database = '{}' AND name LIKE '%\\\\_preclustered'",
        escape_ch_literal(db),
    );
    let rows = match ctx
        .client
        .reading_from_primary()
        .query_json_rows::<Value>(&list_sql)
        .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(
                error = %err,
                "DropPreclusteredAnalyticsBackupTables: could not list *_preclustered tables; continuing"
            );
            return Ok(());
        }
    };

    for row in rows {
        let Some(name) = row.get("name").and_then(Value::as_str) else {
            continue;
        };
        if !is_valid_preclustered_table_name(name) {
            continue;
        }
        let drop_sql = format!("DROP TABLE IF EXISTS {db}.{name} ON CLUSTER '{cluster}'");
        if let Err(err) = ctx
            .client
            .execute_on_server_with_settings(&drop_sql, &[("max_table_size_to_drop", "0")])
            .await
        {
            tracing::warn!(
                table = name,
                error = %err,
                "DropPreclusteredAnalyticsBackupTables: could not drop backup table; continuing"
            );
        }
    }
    Ok(())
}

// ============================================================================
// 2. ConvertAnalyticsTablesToCluster (#90)
// ============================================================================

async fn target_has_aggregate_type_drift(
    ctx: ClickHouseMigrationContext<'_>,
    target_table: &str,
) -> Result<bool, String> {
    let Some(target_obj) = ctx.baseline.find_object(target_table) else {
        return Ok(false);
    };
    let live = column_types(ctx, target_table).await?;
    if live.is_empty() {
        return Ok(false);
    }
    for col in target_obj.column_definitions() {
        let expected_norm = normalize_type(
            col.definition
                .split(" DEFAULT ")
                .next()
                .unwrap_or(&col.definition)
                .split(" CODEC(")
                .next()
                .unwrap_or(&col.definition),
        );
        if !expected_norm.starts_with("aggregatefunction(")
            && !expected_norm.starts_with("simpleaggregatefunction(")
        {
            continue;
        }
        if let Some(live_ty) = live.get(&col.name) {
            if normalize_type(live_ty) != expected_norm {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

async fn convert_analytics_tables_to_cluster(
    ctx: ClickHouseMigrationContext<'_>,
) -> Result<(), String> {
    let db = ctx.target.database();
    let cluster = ctx.target.cluster();

    for obj in ctx
        .baseline
        .objects()
        .iter()
        .filter(|o| o.kind() == ObjectKind::MaterializedView)
    {
        let mv_name = obj.name();
        let step: Result<(), String> = async {
            let target_table = extract_to_target_table(obj.statement());
            if let Some(target_tbl) = target_table {
                if target_has_aggregate_type_drift(ctx, target_tbl).await? {
                    tracing::info!(
                        view = mv_name,
                        target = target_tbl,
                        "ConvertAnalyticsTablesToCluster: deferring view until target aggregate types migrate"
                    );
                    return Ok(());
                }
            }

            let existing = get_create_table_query(ctx, mv_name).await?;
            let Some(live_ddl) = existing else {
                let create_sql = ctx.target.render(obj);
                ctx.client
                    .execute_on_server(&create_sql)
                    .await
                    .map_err(|err| err.to_string())?;
                return Ok(());
            };

            let live_lower = live_ddl.to_ascii_lowercase();
            let mut drifted = false;
            if let Some(src) = extract_from_source_table(obj.statement()) {
                if !live_lower.contains(&src.to_ascii_lowercase()) {
                    drifted = true;
                }
            }
            if let Some(dst) = target_table {
                if !live_lower.contains(&dst.to_ascii_lowercase()) {
                    drifted = true;
                }
            }
            for state_fn in extract_state_tokens(obj.statement()) {
                if !live_lower.contains(&format!("{state_fn}(")) {
                    drifted = true;
                    break;
                }
            }
            if !drifted {
                let live_cols = column_types(ctx, mv_name).await?;
                if obj.columns().iter().any(|c| !live_cols.contains_key(c)) {
                    drifted = true;
                }
            }
            if !drifted {
                return Ok(());
            }

            let drop_sql = format!("DROP VIEW IF EXISTS {db}.{mv_name} ON CLUSTER '{cluster}' SYNC");
            ctx.client
                .execute_on_server(&drop_sql)
                .await
                .map_err(|err| err.to_string())?;
            let create_sql = ctx.target.render(obj);
            ctx.client
                .execute_on_server(&create_sql)
                .await
                .map_err(|err| err.to_string())?;
            Ok(())
        }
        .await;

        if let Err(err) = step {
            tracing::warn!(
                view = mv_name,
                error = %err,
                "ConvertAnalyticsTablesToCluster: could not reconcile materialized view; continuing"
            );
        }
    }
    Ok(())
}

// ============================================================================
// 3. AddMetricEntityMinuteAggregateMaterializedViews (#91)
// ============================================================================

async fn add_metric_entity_minute_aggregate_materialized_views(
    ctx: ClickHouseMigrationContext<'_>,
) -> Result<(), String> {
    let db = ctx.target.database();
    let cluster = ctx.target.cluster();

    if !table_exists(ctx, "MetricItemV3").await? {
        return Ok(());
    }

    let parts_sql = format!(
        "SELECT DISTINCT partition \
         FROM clusterAllReplicas('{cluster}', system.parts) \
         WHERE database = '{}' AND table = 'MetricItemV3Local' AND active \
         ORDER BY partition ASC",
        escape_ch_literal(db),
    );
    let part_rows = ctx
        .client
        .reading_from_primary()
        .query_json_rows::<Value>(&parts_sql)
        .await
        .map_err(|err| {
            format!("AddMetricEntityMinuteAggregateMaterializedViews: list partitions: {err}")
        })?;

    let mut partitions: Vec<String> = Vec::with_capacity(part_rows.len());
    for row in part_rows {
        let Some(part) = row.get("partition").and_then(Value::as_str) else {
            continue;
        };
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return Err(format!(
                "AddMetricEntityMinuteAggregateMaterializedViews: invalid partition id '{part}'"
            ));
        }
        partitions.push(part.to_string());
    }

    if partitions.is_empty() {
        let probe_sql = format!("SELECT 1 AS present FROM {db}.MetricItemV3 LIMIT 1");
        let probe = ctx
            .client
            .reading_from_primary()
            .query_json_rows::<Value>(&probe_sql)
            .await
            .map_err(|err| {
                format!("AddMetricEntityMinuteAggregateMaterializedViews: probe failed: {err}")
            })?;
        if !probe.is_empty() {
            return Err(
                "AddMetricEntityMinuteAggregateMaterializedViews: MetricItemV3 has rows but no active MetricItemV3Local partitions were found"
                    .to_string(),
            );
        }
        return Ok(());
    }

    let mut failures = Vec::new();
    for target in ENTITY_AGG_TARGETS {
        let step: Result<(), String> = async {
            if !table_exists(ctx, target.dist_table).await?
                || !table_exists(ctx, target.local_table).await?
            {
                return Err(format!(
                    "target tables {}/{} missing",
                    target.dist_table, target.local_table
                ));
            }
            let mv_obj = ctx
                .baseline
                .find_object(target.mv_name)
                .ok_or_else(|| format!("baseline missing {}", target.mv_name))?;
            let raw_select = mv_obj
                .materialized_view_select()
                .ok_or_else(|| format!("baseline {} has no SELECT body", target.mv_name))?;
            let rendered_select = ctx.target.render_sql(raw_select);

            let drop_mv = format!(
                "DROP VIEW IF EXISTS {db}.{} ON CLUSTER '{cluster}' SYNC",
                target.mv_name
            );
            ctx.client
                .execute_on_server(&drop_mv)
                .await
                .map_err(|err| err.to_string())?;

            let trunc_sql = format!(
                "TRUNCATE TABLE IF EXISTS {db}.{} ON CLUSTER '{cluster}'",
                target.local_table
            );
            ctx.client
                .execute_on_server_with_settings(&trunc_sql, &[("max_table_size_to_drop", "0")])
                .await
                .map_err(|err| err.to_string())?;

            let distributed_select = rendered_select.replace(
                &format!("FROM {db}.MetricItemV3Local"),
                &format!("FROM {db}.MetricItemV3"),
            );
            let insert_cols = format!(
                "projectId, name, {}, bucketTime, valueSumState, valueCountState, valueMinState, valueMaxState, retentionDate",
                target.entity_col
            );

            for partition in &partitions {
                let chunk_select = distributed_select.replacen(
                    "WHERE ",
                    &format!("WHERE toYYYYMMDD(time) = {partition} AND "),
                    1,
                );
                let insert_sql = format!(
                    "INSERT INTO {db}.{} ({insert_cols}) {chunk_select}",
                    target.dist_table
                );
                let query_id = format!(
                    "AddMetricEntityMinuteAggregateMaterializedViews:{}:{partition}",
                    target.dist_table
                );
                ctx.client
                    .execute_on_server_with_settings(
                        &insert_sql,
                        &[
                            ("query_id", query_id.as_str()),
                            ("max_execution_time", "1800"),
                            ("insert_distributed_sync", "1"),
                        ],
                    )
                    .await
                    .map_err(|err| format!("partition {partition}: {err}"))?;
            }

            let create_mv = format!(
                "CREATE MATERIALIZED VIEW IF NOT EXISTS {db}.{} ON CLUSTER '{cluster}' \
                 TO {db}.{} AS {rendered_select}",
                target.mv_name, target.local_table
            );
            ctx.client
                .execute_on_server(&create_mv)
                .await
                .map_err(|err| err.to_string())?;
            Ok(())
        }
        .await;

        if let Err(err) = step {
            tracing::error!(
                target = target.dist_table,
                error = %err,
                "AddMetricEntityMinuteAggregateMaterializedViews failed"
            );
            failures.push(format!("{}: {err}", target.dist_table));
        }
    }

    if !failures.is_empty() {
        return Err(format!(
            "AddMetricEntityMinuteAggregateMaterializedViews failed: {}",
            failures.join("; ")
        ));
    }
    Ok(())
}

// ============================================================================
// 4. MigrateMetricAggregatesToStrictSchema (#93)
// ============================================================================

async fn migrate_metric_aggregates_to_strict_schema(
    ctx: ClickHouseMigrationContext<'_>,
) -> Result<(), String> {
    let db = ctx.target.database();
    let cluster = ctx.target.cluster();

    for target in STRICT_METRIC_AGG_TARGETS {
        if !table_exists(ctx, target.local_table).await? {
            continue;
        }
        let cols = column_types(ctx, target.local_table).await?;
        let legacy_cols: Vec<&str> = ["_id", "createdAt", "updatedAt"]
            .into_iter()
            .filter(|c| cols.contains_key(*c))
            .collect();

        let retention_needs_migration = if target.has_retention_date {
            let ty = cols.get("retentionDate").ok_or_else(|| {
                format!(
                    "MigrateMetricAggregatesToStrictSchema: {}.retentionDate missing",
                    target.local_table
                )
            })?;
            let norm = normalize_type(ty);
            if norm != "simpleaggregatefunction(max,datetime)" && norm != "datetime" {
                return Err(format!(
                    "MigrateMetricAggregatesToStrictSchema: unexpected {}.retentionDate type '{ty}'",
                    target.local_table
                ));
            }
            norm != "simpleaggregatefunction(max,datetime)"
        } else {
            false
        };

        let ddl = get_create_table_query(ctx, target.local_table)
            .await?
            .ok_or_else(|| {
                format!(
                    "MigrateMetricAggregatesToStrictSchema: could not read DDL for {}",
                    target.local_table
                )
            })?;
        let has_compat = ddl.contains("allow_dimensions_outside_sorting_key");

        if legacy_cols.is_empty() && !retention_needs_migration && !has_compat {
            continue;
        }

        let dist_obj = ctx
            .baseline
            .find_object(target.dist_table)
            .ok_or_else(|| format!("baseline missing {}", target.dist_table))?;
        let mv_obj = ctx
            .baseline
            .find_object(target.mv_name)
            .ok_or_else(|| format!("baseline missing {}", target.mv_name))?;

        let drop_mv = format!(
            "DROP VIEW IF EXISTS {db}.{} ON CLUSTER '{cluster}' SYNC",
            target.mv_name
        );
        ctx.client
            .execute_on_server(&drop_mv)
            .await
            .map_err(|err| format!("{}: {err}", target.mv_name))?;

        let mut clauses: Vec<String> = legacy_cols
            .iter()
            .map(|c| format!("DROP COLUMN IF EXISTS `{c}`"))
            .collect();
        if retention_needs_migration {
            clauses.push(
                "MODIFY COLUMN `retentionDate` SimpleAggregateFunction(max, DateTime)".to_string(),
            );
        }
        if has_compat {
            clauses.push("RESET SETTING allow_dimensions_outside_sorting_key".to_string());
        }
        let alter_sql = format!(
            "ALTER TABLE {db}.{} ON CLUSTER '{cluster}' {}",
            target.local_table,
            clauses.join(", ")
        );
        ctx.client
            .execute_on_server(&alter_sql)
            .await
            .map_err(|err| format!("{}: {err}", target.local_table))?;

        let replace_dist = ctx.target.render_replace(dist_obj);
        ctx.client
            .execute_on_server(&replace_dist)
            .await
            .map_err(|err| format!("{}: {err}", target.dist_table))?;

        let create_mv = ctx.target.render(mv_obj);
        ctx.client
            .execute_on_server(&create_mv)
            .await
            .map_err(|err| format!("{}: {err}", target.mv_name))?;

        // Post-verify strict schema converged cleanly.
        let after_cols = column_types(ctx, target.local_table).await?;
        for col in ["_id", "createdAt", "updatedAt"] {
            if after_cols.contains_key(col) {
                return Err(format!(
                    "MigrateMetricAggregatesToStrictSchema: {}.{} still present after drop",
                    target.local_table, col
                ));
            }
        }
        if target.has_retention_date {
            let after_ty = after_cols
                .get("retentionDate")
                .map(|s| normalize_type(s))
                .unwrap_or_default();
            if after_ty != "simpleaggregatefunction(max,datetime)" {
                return Err(format!(
                    "MigrateMetricAggregatesToStrictSchema: {}.retentionDate type is '{after_ty}' after alter",
                    target.local_table
                ));
            }
        }
        if let Some(after_ddl) = get_create_table_query(ctx, target.local_table).await? {
            if after_ddl.contains("allow_dimensions_outside_sorting_key") {
                return Err(format!(
                    "MigrateMetricAggregatesToStrictSchema: {} still has allow_dimensions_outside_sorting_key",
                    target.local_table
                ));
            }
        }
    }

    Ok(())
}

// ============================================================================
// 5. BackfillAuditLogRootResource (#112)
// ============================================================================

async fn backfill_audit_log_root_resource(
    ctx: ClickHouseMigrationContext<'_>,
) -> Result<(), String> {
    if !table_exists(ctx, "AuditLogV2Local").await? {
        return Ok(());
    }
    let db = ctx.target.database();
    let cluster = ctx.target.cluster();

    for table in ["AuditLogV2Local", "AuditLogV2"] {
        if !table_exists(ctx, table).await? {
            continue;
        }
        let Some(obj) = ctx.baseline.find_object(table) else {
            continue;
        };
        let live = column_types(ctx, table).await?;
        for col_name in ["rootResourceType", "rootResourceId"] {
            if live.contains_key(col_name) {
                continue;
            }
            if let Some(col_def) = obj.find_column_def(col_name) {
                let ddl = ctx.target.render_add_column(table, col_def);
                ctx.client
                    .execute_on_server(&ddl)
                    .await
                    .map_err(|err| err.to_string())?;
                if table == "AuditLogV2Local" && col_name == "rootResourceId" {
                    let idx_sql = format!(
                        "ALTER TABLE {db}.AuditLogV2Local ON CLUSTER '{cluster}' \
                         ADD INDEX IF NOT EXISTS idx_root_resource_id rootResourceId \
                         TYPE bloom_filter(0.01) GRANULARITY 1"
                    );
                    ctx.client
                        .execute_on_server(&idx_sql)
                        .await
                        .map_err(|err| err.to_string())?;
                }
            }
        }
    }

    let update_sql = format!(
        "ALTER TABLE {db}.AuditLogV2Local ON CLUSTER '{cluster}' \
         UPDATE rootResourceType = resourceType, rootResourceId = resourceId \
         WHERE rootResourceId IS NULL"
    );
    ctx.client
        .execute_on_server_with_settings(&update_sql, &[("mutations_sync", "0")])
        .await
        .map_err(|err| format!("BackfillAuditLogRootResource: {err}"))?;
    Ok(())
}

// ============================================================================
// 6. RepairGoogleSecOpsDetectionSeverity (#113)
// ============================================================================

pub(crate) fn google_secops_severity_repair_sql(db: &str, cluster: &str) -> String {
    let trimmed =
        |expr: &str| format!("replaceRegexpAll({expr}, '^[[:space:]]+|[[:space:]]+$', '')");

    let aliases: &[(&str, &str)] = &[
        ("NONE", "Informational"),
        ("INFO", "Informational"),
        ("INFORMATION", "Informational"),
        ("INFORMATIONAL", "Informational"),
        ("NOTICE", "Informational"),
        ("DEBUG", "Informational"),
        ("LOW", "Low"),
        ("WARN", "Low"),
        ("WARNING", "Low"),
        ("MEDIUM", "Medium"),
        ("MODERATE", "Medium"),
        ("ERR", "Medium"),
        ("ERROR", "Medium"),
        ("HIGH", "High"),
        ("SEVERE", "High"),
        ("CRITICAL", "Critical"),
        ("CRIT", "Critical"),
        ("ALERT", "Critical"),
        ("FATAL", "Fatal"),
        ("EMERGENCY", "Fatal"),
    ];
    let alias_keys = aliases
        .iter()
        .map(|(k, _)| format!("'{k}'"))
        .collect::<Vec<_>>()
        .join(", ");
    let alias_vals = aliases
        .iter()
        .map(|(_, v)| format!("'{v}'"))
        .collect::<Vec<_>>()
        .join(", ");

    let grade_text = |expr: &str| {
        format!(
            "transform(upperUTF8({}), [{alias_keys}], [{alias_vals}], '')",
            trimmed(expr)
        )
    };
    let grade_risk_score = |expr: &str| {
        format!(
            "arrayMap(score -> multiIf(NOT isFinite(score) OR score <= 0, '', \
             score >= 90, 'Critical', score >= 80, 'High', score >= 50, 'Medium', \
             score >= 20, 'Low', score >= 0, 'Informational', ''), \
             [ifNull(toFloat64OrNull({}), 0)])[1]",
            trimmed(expr)
        )
    };
    let first_keyed_grade = |list_pat: &str, key: &str, grade_fn: &dyn Fn(&str) -> String| {
        let key_pat = format!("^detection[.](0[.])?{list_pat}[.][0-9]+[.]key$");
        let keys = format!(
            "arraySort(entryKey -> toUInt64OrZero(extract(entryKey, '[.]([0-9]+)[.]key$')), \
             arrayFilter(entryKey -> match(entryKey, '{key_pat}'), mapKeys(attributes)))"
        );
        let val = "attributes[concat(substring(entryKey, 1, length(entryKey) - 3), 'value')]";
        format!(
            "arrayFirst(entryGrade -> entryGrade != '', \
             arrayMap(entryKey -> if(lowerUTF8({}) = '{key}', {}, ''), {keys}))",
            trimmed("attributes[entryKey]"),
            grade_fn(val),
        )
    };

    let grade_expr = format!(
        "arrayFirst(grade -> grade != '', [{}, {}, {}, {}])",
        grade_text(
            "if(attributes['detection.0.severity'] != '', attributes['detection.0.severity'], attributes['detection.severity'])"
        ),
        grade_text("attributes['severity']"),
        first_keyed_grade("(ruleLabels|rule_labels)", "severity", &grade_text),
        first_keyed_grade("outcomes", "risk_score", &grade_risk_score),
    );
    let sev_id_expr = format!(
        "transform({grade_expr}, \
         ['Unknown', 'Informational', 'Low', 'Medium', 'High', 'Critical', 'Fatal', 'Other'], \
         [0, 1, 2, 3, 4, 5, 6, 99], 0)"
    );

    format!(
        "ALTER TABLE {db}.SecurityEventItemV1Local ON CLUSTER '{cluster}' \
         UPDATE severityName = {grade_expr}, severityId = {sev_id_expr} \
         WHERE vendorName = 'Google' \
           AND productName = 'Google SecOps' \
           AND classUid = 2004 \
           AND severityId = 0 \
           AND {grade_expr} != ''"
    )
}

async fn repair_google_secops_detection_severity(
    ctx: ClickHouseMigrationContext<'_>,
) -> Result<(), String> {
    if !table_exists(ctx, "SecurityEventItemV1Local").await? {
        return Ok(());
    }
    let sql = google_secops_severity_repair_sql(ctx.target.database(), ctx.target.cluster());
    ctx.client
        .execute_on_server_with_settings(&sql, &[("mutations_sync", "0")])
        .await
        .map_err(|err| format!("RepairGoogleSecOpsDetectionSeverity: {err}"))?;
    Ok(())
}

// ============================================================================
// 7 & 8. Mixed Retention TTL Migrations (#120, #121)
// ============================================================================

async fn drop_ttl_only_drop_parts_from_mixed_retention_tables(
    ctx: ClickHouseMigrationContext<'_>,
) -> Result<(), String> {
    let db = ctx.target.database();
    let cluster = ctx.target.cluster();
    let mut failures = Vec::new();
    for &table in MIXED_RETENTION_TABLES {
        let step: Result<(), String> = async {
            if !table_exists(ctx, table).await? {
                return Ok(());
            }
            let sql = format!(
                "ALTER TABLE {db}.{table} ON CLUSTER '{cluster}' \
                 MODIFY SETTING ttl_only_drop_parts = 0"
            );
            ctx.client
                .execute_on_server(&sql)
                .await
                .map_err(|err| err.to_string())?;
            Ok(())
        }
        .await;
        if let Err(err) = step {
            failures.push(format!("{table}: {err}"));
        }
    }
    if !failures.is_empty() {
        return Err(format!(
            "DropTtlOnlyDropPartsFromMixedRetentionTables failed: {}",
            failures.join("; ")
        ));
    }
    Ok(())
}

async fn round_ttl_to_day_on_mixed_retention_tables(
    ctx: ClickHouseMigrationContext<'_>,
) -> Result<(), String> {
    let db = ctx.target.database();
    let cluster = ctx.target.cluster();
    let mut failures = Vec::new();
    for &table in MIXED_RETENTION_TABLES {
        let step: Result<(), String> = async {
            if !table_exists(ctx, table).await? {
                return Ok(());
            }
            let ttl = ctx
                .baseline
                .find_object(table)
                .and_then(|o| o.ttl_expression())
                .ok_or_else(|| format!("baseline missing TTL for {table}"))?;
            let sql = format!("ALTER TABLE {db}.{table} ON CLUSTER '{cluster}' MODIFY TTL {ttl}");
            ctx.client
                .execute_on_server_with_settings(&sql, &[("materialize_ttl_after_modify", "0")])
                .await
                .map_err(|err| err.to_string())?;
            Ok(())
        }
        .await;
        if let Err(err) = step {
            failures.push(format!("{table}: {err}"));
        }
    }
    if !failures.is_empty() {
        return Err(format!(
            "RoundTtlToDayOnMixedRetentionTables failed: {}",
            failures.join("; ")
        ));
    }
    Ok(())
}

// ============================================================================
// 9. MaterializeAttributeValuesIndex (#137)
// ============================================================================

async fn materialize_attribute_values_index(
    ctx: ClickHouseMigrationContext<'_>,
) -> Result<(), String> {
    let db = ctx.target.database();
    let cluster = ctx.target.cluster();
    let mut failures = Vec::new();
    for &table in ATTRIBUTE_VALUES_INDEX_TABLES {
        let step: Result<(), String> = async {
            let Some(idx_def) = ctx
                .baseline
                .find_object(table)
                .and_then(|o| o.find_skip_index("idx_attribute_values"))
            else {
                return Ok(());
            };
            if !table_exists(ctx, table).await? {
                return Ok(());
            }
            let add_sql = ctx.target.render_add_index(table, idx_def);
            ctx.client
                .execute_on_server(&add_sql)
                .await
                .map_err(|err| err.to_string())?;
            let mat_sql = format!(
                "ALTER TABLE {db}.{table} ON CLUSTER '{cluster}' \
                 MATERIALIZE INDEX idx_attribute_values"
            );
            ctx.client
                .execute_on_server_with_settings(&mat_sql, &[("mutations_sync", "0")])
                .await
                .map_err(|err| err.to_string())?;
            Ok(())
        }
        .await;
        if let Err(err) = step {
            failures.push(format!("{table}: {err}"));
        }
    }
    if !failures.is_empty() {
        return Err(format!(
            "MaterializeAttributeValuesIndex failed: {}",
            failures.join("; ")
        ));
    }
    Ok(())
}

// ============================================================================
// 10. AddIsEntrySpanToSpanTable (#154)
// ============================================================================

async fn add_is_entry_span_to_span_table(
    ctx: ClickHouseMigrationContext<'_>,
) -> Result<(), String> {
    let db = ctx.target.database();
    let cluster = ctx.target.cluster();
    let Some(storage_obj) = ctx.baseline.find_object("SpanItemV3Local") else {
        return Ok(());
    };
    let Some(col) = storage_obj.find_column_def("isEntrySpan") else {
        return Ok(());
    };
    let Some(default_expr) = col.default_expression() else {
        return Ok(());
    };
    let idx_def = storage_obj.find_skip_index("idx_is_entry_span");

    let mut failures = Vec::new();
    for (table, is_storage) in [("SpanItemV3Local", true), ("SpanItemV3", false)] {
        let step: Result<(), String> = async {
            if !table_exists(ctx, table).await? {
                return Ok(());
            }
            match get_column_default(ctx, table, "isEntrySpan").await? {
                None => {
                    let add_sql = if is_storage {
                        ctx.target.render_add_column(table, col)
                    } else {
                        format!(
                            "ALTER TABLE {db}.{table} ON CLUSTER '{cluster}' \
                             ADD COLUMN IF NOT EXISTS `isEntrySpan` Bool DEFAULT {default_expr}"
                        )
                    };
                    ctx.client
                        .execute_on_server(&add_sql)
                        .await
                        .map_err(|err| err.to_string())?;
                    if is_storage {
                        if let Some(idx) = idx_def {
                            let idx_sql = ctx.target.render_add_index(table, idx);
                            ctx.client
                                .execute_on_server(&idx_sql)
                                .await
                                .map_err(|err| err.to_string())?;
                        }
                    }
                }
                Some((kind, expr))
                    if kind == "DEFAULT"
                        && normalize_expression(&expr) == normalize_expression(default_expr) => {}
                Some(_) => {
                    let mod_sql = format!(
                        "ALTER TABLE {db}.{table} ON CLUSTER '{cluster}' \
                         MODIFY COLUMN `isEntrySpan` DEFAULT {default_expr}"
                    );
                    ctx.client
                        .execute_on_server(&mod_sql)
                        .await
                        .map_err(|err| err.to_string())?;
                }
            }
            Ok(())
        }
        .await;
        if let Err(err) = step {
            failures.push(format!("{table}: {err}"));
        }
    }
    if !failures.is_empty() {
        return Err(format!(
            "AddIsEntrySpanToSpanTable failed: {}",
            failures.join("; ")
        ));
    }
    Ok(())
}

// ============================================================================
// 11. RedactPersonalDataInProductAnalyticsPages (#175)
// ============================================================================

async fn redact_personal_data_in_product_analytics_pages(
    ctx: ClickHouseMigrationContext<'_>,
) -> Result<(), String> {
    if !table_exists(ctx, "RumProductAnalyticsEventV1Local").await? {
        return Ok(());
    }
    let db = ctx.target.database();
    let cluster = ctx.target.cluster();
    let pattern = "^(?:[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}|[0-9A-Fa-f]{24}|[!-.0-?A-~]{1,64}@[!-.0-?A-~]{1,253}\\\\.[!-.0-?A-~]{1,63}|[0-9]{9,}|[A-Za-z0-9_-]{32,})$";
    let decoded =
        "if(match(segment, '%[0-9A-Fa-f]?([^0-9A-Fa-f]|$)'), segment, decodeURLComponent(segment))";
    let is_id = format!("match({decoded}, '{pattern}')");
    let has_id = |col: &str| format!("arrayExists(segment -> {is_id}, splitByChar('/', {col}))");
    let redacted = |col: &str| {
        format!(
            "arrayStringConcat(arrayMap(segment -> if({is_id}, '[redacted]', segment), splitByChar('/', {col})), '/')"
        )
    };

    let del_sql = format!(
        "ALTER TABLE {db}.RumProductAnalyticsEventV1Local ON CLUSTER '{cluster}' \
         DELETE WHERE kind = 'page' AND {}",
        has_id("name")
    );
    ctx.client
        .execute_on_server_with_settings(&del_sql, &[("mutations_sync", "0")])
        .await
        .map_err(|err| format!("RedactPersonalDataInProductAnalyticsPages (delete): {err}"))?;

    let upd_sql = format!(
        "ALTER TABLE {db}.RumProductAnalyticsEventV1Local ON CLUSTER '{cluster}' \
         UPDATE page = {} WHERE kind != 'page' AND {}",
        redacted("page"),
        has_id("page")
    );
    ctx.client
        .execute_on_server_with_settings(&upd_sql, &[("mutations_sync", "0")])
        .await
        .map_err(|err| format!("RedactPersonalDataInProductAnalyticsPages (update): {err}"))?;
    Ok(())
}

// ============================================================================
// 12 & 16. RumProductAnalyticsSessionV1_mv MODIFY QUERY (#176, #196)
// ============================================================================

async fn modify_product_analytics_session_mv_query(
    ctx: ClickHouseMigrationContext<'_>,
    migration_name: &str,
) -> Result<(), String> {
    let view = "RumProductAnalyticsSessionV1_mv";
    if !table_exists(ctx, view).await? {
        return Ok(());
    }
    let Some(raw_select) = ctx
        .baseline
        .find_object(view)
        .and_then(|o| o.materialized_view_select())
    else {
        return Err(format!("{migration_name}: baseline missing {view} SELECT"));
    };
    let select_sql = ctx.target.render_sql(raw_select);
    let alter_sql = format!(
        "ALTER TABLE {}.{view} ON CLUSTER '{}' MODIFY QUERY {select_sql}",
        ctx.target.database(),
        ctx.target.cluster()
    );
    ctx.client
        .execute_on_server(&alter_sql)
        .await
        .map_err(|err| format!("{migration_name}: {err}"))?;
    Ok(())
}

// ============================================================================
// 13 & 14. ScrubProductAnalyticsAddresses (#177) & ScrubSessionReplayAddresses (#178)
// ============================================================================

async fn scrub_product_analytics_addresses(
    ctx: ClickHouseMigrationContext<'_>,
) -> Result<(), String> {
    let db = ctx.target.database();
    let cluster = ctx.target.cluster();

    if table_exists(ctx, "RumProductAnalyticsEventV1Local").await? {
        let del_sql = format!(
            "ALTER TABLE {db}.RumProductAnalyticsEventV1Local ON CLUSTER '{cluster}' \
             DELETE WHERE kind = 'page' AND {}",
            has_identifier_segment_sql("name"),
        );
        ctx.client
            .execute_on_server_with_settings(&del_sql, &[("mutations_sync", "0")])
            .await
            .map_err(|err| format!("ScrubProductAnalyticsAddresses (events delete): {err}"))?;

        let page_sql = format!(
            "ALTER TABLE {db}.RumProductAnalyticsEventV1Local ON CLUSTER '{cluster}' \
             UPDATE page = {} WHERE kind != 'page' AND {}",
            redacted_path_sql("page"),
            has_identifier_segment_sql("page"),
        );
        ctx.client
            .execute_on_server_with_settings(&page_sql, &[("mutations_sync", "0")])
            .await
            .map_err(|err| format!("ScrubProductAnalyticsAddresses (events page): {err}"))?;

        let props_sql = format!(
            "ALTER TABLE {db}.RumProductAnalyticsEventV1Local ON CLUSTER '{cluster}' \
             UPDATE properties = {}, userProperties = {} \
             WHERE {} OR {}",
            scrubbed_map_sql("properties"),
            scrubbed_map_sql("userProperties"),
            map_has_unscrubbed_address_sql("properties"),
            map_has_unscrubbed_address_sql("userProperties"),
        );
        ctx.client
            .execute_on_server_with_settings(&props_sql, &[("mutations_sync", "0")])
            .await
            .map_err(|err| format!("ScrubProductAnalyticsAddresses (events props): {err}"))?;
    }

    if table_exists(ctx, "RumProductAnalyticsSessionV1Local").await? {
        let sess_sql = format!(
            "ALTER TABLE {db}.RumProductAnalyticsSessionV1Local ON CLUSTER '{cluster}' \
             UPDATE entryPage = {}, \
                    pages = arrayMap(paUrl -> if({}, {}, paUrl), pages) \
             WHERE {} OR arrayExists(paUrl -> {}, pages)",
            redacted_path_sql("entryPage"),
            address_has_identifier_sql("paUrl"),
            scrubbed_address_sql("paUrl"),
            has_identifier_segment_sql("entryPage"),
            address_has_identifier_sql("paUrl"),
        );
        ctx.client
            .execute_on_server_with_settings(&sess_sql, &[("mutations_sync", "0")])
            .await
            .map_err(|err| format!("ScrubProductAnalyticsAddresses (sessions): {err}"))?;
    }

    if table_exists(ctx, "MetricItemV3Local").await? {
        let metric_sql = format!(
            "ALTER TABLE {db}.MetricItemV3Local ON CLUSTER '{cluster}' \
             UPDATE attributes = {} \
             WHERE primaryEntityType = 'RealUserMonitor' \
               AND NOT arrayExists(paKey -> startsWith(paKey, 'resource.'), mapKeys(attributes)) \
               AND {}",
            scrubbed_map_sql("attributes"),
            map_has_unscrubbed_address_sql("attributes"),
        );
        ctx.client
            .execute_on_server_with_settings(&metric_sql, &[("mutations_sync", "0")])
            .await
            .map_err(|err| format!("ScrubProductAnalyticsAddresses (metrics): {err}"))?;
    }

    Ok(())
}

async fn scrub_session_replay_addresses(ctx: ClickHouseMigrationContext<'_>) -> Result<(), String> {
    let db = ctx.target.database();
    let cluster = ctx.target.cluster();
    let redacted_or_same = |expr: &str| {
        format!(
            "if({}, {}, {expr})",
            address_has_identifier_sql(expr),
            redacted_address_sql(expr)
        )
    };

    if table_exists(ctx, "RumSessionV1Local").await? {
        let sql = format!(
            "ALTER TABLE {db}.RumSessionV1Local ON CLUSTER '{cluster}' \
             UPDATE entryUrl = {}, exitUrl = {}, \
                    routes = arrayMap(paUrl -> {}, routes) \
             WHERE {} OR {} OR arrayExists(paUrl -> {}, routes)",
            redacted_or_same("entryUrl"),
            redacted_or_same("exitUrl"),
            redacted_or_same("paUrl"),
            address_has_identifier_sql("entryUrl"),
            address_has_identifier_sql("exitUrl"),
            address_has_identifier_sql("paUrl"),
        );
        ctx.client
            .execute_on_server_with_settings(&sql, &[("mutations_sync", "0")])
            .await
            .map_err(|err| format!("ScrubSessionReplayAddresses (RumSessionV1Local): {err}"))?;
    }

    if table_exists(ctx, "RumSessionChunkV1Local").await? {
        let sql = format!(
            "ALTER TABLE {db}.RumSessionChunkV1Local ON CLUSTER '{cluster}' \
             UPDATE url = {}, routes = arrayMap(paUrl -> {}, routes) \
             WHERE {} OR arrayExists(paUrl -> {}, routes)",
            redacted_or_same("url"),
            redacted_or_same("paUrl"),
            address_has_identifier_sql("url"),
            address_has_identifier_sql("paUrl"),
        );
        ctx.client
            .execute_on_server_with_settings(&sql, &[("mutations_sync", "0")])
            .await
            .map_err(|err| {
                format!("ScrubSessionReplayAddresses (RumSessionChunkV1Local): {err}")
            })?;
    }

    // Re-run product analytics scrub for standard-base64 padding rules (#8489).
    scrub_product_analytics_addresses(ctx).await
}

// ============================================================================
// 15. BackfillTelemetryMilestonesFromClickhouse (#194, PG + CH)
// ============================================================================

struct TelemetryMilestoneTable {
    table: &'static str,
    time_col: &'static str,
    milestone: ActivationMilestone,
}

const TELEMETRY_MILESTONE_TABLES: &[TelemetryMilestoneTable] = &[
    TelemetryMilestoneTable {
        table: "LogItemV3",
        time_col: "time",
        milestone: ActivationMilestone::FirstLogsReceived,
    },
    TelemetryMilestoneTable {
        table: "SpanItemV3",
        time_col: "startTime",
        milestone: ActivationMilestone::FirstTracesReceived,
    },
    TelemetryMilestoneTable {
        table: "MetricItemV3",
        time_col: "time",
        milestone: ActivationMilestone::FirstMetricsReceived,
    },
    TelemetryMilestoneTable {
        table: "ExceptionItemV3",
        time_col: "time",
        milestone: ActivationMilestone::FirstExceptionsReceived,
    },
    TelemetryMilestoneTable {
        table: "ProfileItemV3",
        time_col: "startTime",
        milestone: ActivationMilestone::FirstProfilesReceived,
    },
    TelemetryMilestoneTable {
        table: "ProfileSampleItemV3",
        time_col: "time",
        milestone: ActivationMilestone::FirstProfilesReceived,
    },
];

/// Whether a read of many projects at once ran into a limit that a read of each one may keep to:
/// on its rows, its bytes, its time, its speed or its memory. Some functions of the client tell the
/// kind of such an error, and `execute` passes on what ClickHouse said.
fn is_read_too_large(error: &ClickHouseError) -> bool {
    match error {
        ClickHouseError::TooLarge { .. } | ClickHouseError::Timeout(_) => true,
        other => {
            let said = other.to_string().to_ascii_lowercase();
            let limits = [
                "code: 158",
                "too_many_rows",
                "code: 307",
                "too_many_bytes",
                "code: 159",
                "timeout_exceeded",
                "code: 160",
                "too_slow",
                "code: 241",
                "memory_limit_exceeded",
            ];
            limits.iter().any(|limit| said.contains(limit))
        }
    }
}

fn parse_json_each_row_ts(body: &str) -> Vec<(Option<Uuid>, i64)> {
    let mut out = Vec::new();
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(row) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let project_id = row
            .get("projectId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok());
        let ms = row
            .get("firstRowAt")
            .and_then(|v| {
                v.as_i64()
                    .or_else(|| v.as_u64().and_then(|u| i64::try_from(u).ok()))
                    .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
            })
            .unwrap_or(0);
        if ms > 0 {
            out.push((project_id, ms));
        }
    }
    out
}

async fn read_milestone_table_for_projects(
    ctx: ClickHouseMigrationContext<'_>,
    spec: &TelemetryMilestoneTable,
    project_ids: &[Uuid],
    deadline: Instant,
) -> HashMap<Uuid, DateTime<Utc>> {
    let mut found: HashMap<Uuid, DateTime<Utc>> = HashMap::new();
    if project_ids.is_empty() || Instant::now() >= deadline {
        return found;
    }
    let db = ctx.target.database();
    let in_list = project_ids
        .iter()
        .map(|id| format!("'{id}'"))
        .collect::<Vec<_>>()
        .join(", ");
    let batch_sql = format!(
        "SELECT projectId, toUnixTimestamp64Milli(min({})) AS firstRowAt \
         FROM {db}.{} \
         WHERE projectId IN ({in_list}) \
         GROUP BY projectId \
         FORMAT JSONEachRow",
        spec.time_col, spec.table
    );

    match ctx
        .client
        .reading_from_primary()
        .query_with_settings(
            &batch_sql,
            &[
                ("max_execution_time", "30"),
                ("max_rows_to_read", "100000000"),
                ("read_overflow_mode", "throw"),
            ],
        )
        .await
    {
        Ok(body) => {
            for (pid, ms) in parse_json_each_row_ts(&body) {
                if let (Some(pid), Some(dt)) = (pid, DateTime::<Utc>::from_timestamp_millis(ms)) {
                    found.insert(pid, dt);
                }
            }
            return found;
        }
        Err(err) => {
            if !is_read_too_large(&err) {
                tracing::warn!(
                    table = spec.table,
                    error = %err,
                    "BackfillTelemetryMilestonesFromClickhouse: batch read failed; skipping batch"
                );
                return found;
            }
        }
    }

    // Fallback per project when a batch read exceeds ClickHouse limits.
    for &pid in project_ids {
        if Instant::now() >= deadline {
            break;
        }
        let single_sql = format!(
            "SELECT toUnixTimestamp64Milli({}) AS firstRowAt \
             FROM {db}.{} \
             WHERE projectId = '{pid}' \
             ORDER BY {} ASC \
             LIMIT 1 \
             FORMAT JSONEachRow",
            spec.time_col, spec.table, spec.time_col
        );
        match ctx
            .client
            .reading_from_primary()
            .query_with_settings(&single_sql, &[("max_execution_time", "10")])
            .await
        {
            Ok(body) => {
                if let Some((_, ms)) = parse_json_each_row_ts(&body).into_iter().next() {
                    if let Some(dt) = DateTime::<Utc>::from_timestamp_millis(ms) {
                        found.insert(pid, dt);
                    }
                }
            }
            Err(err) => {
                tracing::warn!(
                    table = spec.table,
                    project_id = %pid,
                    error = %err,
                    "BackfillTelemetryMilestonesFromClickhouse: per-project fallback read failed"
                );
            }
        }
    }
    found
}

async fn backfill_telemetry_milestones_from_clickhouse(
    pool: &PgPool,
    ctx: ClickHouseMigrationContext<'_>,
) -> Result<(), String> {
    let mut existing_tables: Vec<&TelemetryMilestoneTable> = Vec::new();
    for spec in TELEMETRY_MILESTONE_TABLES {
        match table_exists(ctx, spec.table).await {
            Ok(true) => existing_tables.push(spec),
            Ok(false) => {}
            Err(err) => {
                tracing::warn!(
                    table = spec.table,
                    error = %err,
                    "BackfillTelemetryMilestonesFromClickhouse: could not check table existence"
                );
            }
        }
    }
    if existing_tables.is_empty() {
        return Ok(());
    }

    let milestone_names: Vec<String> = existing_tables
        .iter()
        .map(|s| s.milestone.as_str().to_string())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    let deadline = Instant::now() + Duration::from_secs(15 * 60);
    let mut last_id: Option<Uuid> = None;
    let mut written: u64 = 0;

    loop {
        if Instant::now() >= deadline {
            tracing::warn!(
                written,
                "BackfillTelemetryMilestonesFromClickhouse: 15-minute budget reached; stopping"
            );
            break;
        }
        let project_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "Project"
               WHERE ($2::uuid IS NULL OR "_id" > $2::uuid)
               ORDER BY "_id" ASC
               LIMIT $1"#,
        )
        .bind(200_i64)
        .bind(last_id)
        .fetch_all(pool)
        .await
        .map_err(error_text)?;

        if project_ids.is_empty() {
            break;
        }
        let page_len = project_ids.len();
        last_id = project_ids.last().copied();

        let existing_rows = sqlx::query(
            r#"SELECT "projectId", "milestone"
               FROM "ProjectMilestone"
               WHERE "projectId" = ANY($1::uuid[])
                 AND "milestone" = ANY($2::varchar[])"#,
        )
        .bind(&project_ids)
        .bind(&milestone_names)
        .fetch_all(pool)
        .await
        .map_err(error_text)?;

        let mut already_marked: HashSet<(Uuid, String)> = HashSet::new();
        for row in existing_rows {
            let pid: Uuid = row.try_get("projectId").map_err(error_text)?;
            let m: String = row.try_get("milestone").map_err(error_text)?;
            already_marked.insert((pid, m));
        }

        let mut earliest_by_milestone: BTreeMap<&str, HashMap<Uuid, DateTime<Utc>>> =
            BTreeMap::new();
        for spec in &existing_tables {
            if Instant::now() >= deadline {
                break;
            }
            let unmarked: Vec<Uuid> = project_ids
                .iter()
                .copied()
                .filter(|pid| {
                    !already_marked.contains(&(*pid, spec.milestone.as_str().to_string()))
                })
                .collect();
            let found = read_milestone_table_for_projects(ctx, spec, &unmarked, deadline).await;
            let entry = earliest_by_milestone
                .entry(spec.milestone.as_str())
                .or_default();
            for (pid, dt) in found {
                entry
                    .entry(pid)
                    .and_modify(|cur| {
                        if dt < *cur {
                            *cur = dt;
                        }
                    })
                    .or_insert(dt);
            }
        }

        for (milestone, by_project) in earliest_by_milestone {
            if by_project.is_empty() {
                continue;
            }
            let pids: Vec<Uuid> = by_project.keys().copied().collect();
            let times: Vec<DateTime<Utc>> = pids.iter().map(|id| by_project[id]).collect();
            match sqlx::query(
                r#"INSERT INTO "ProjectMilestone" ("projectId", "milestone", "reachedAt", "wasBackfilled", "version")
                   SELECT "project"."_id", $3::varchar,
                          GREATEST(LEAST("reached"."reachedAt", now()), "project"."createdAt"),
                          true, 1
                   FROM unnest($1::uuid[], $2::timestamptz[]) AS "reached"("projectId", "reachedAt")
                   JOIN "Project" AS "project" ON "project"."_id" = "reached"."projectId"
                   ON CONFLICT ("projectId", "milestone") DO NOTHING"#,
            )
            .bind(&pids)
            .bind(&times)
            .bind(milestone)
            .execute(pool)
            .await
            {
                Ok(done) => written += done.rows_affected(),
                Err(err) => {
                    tracing::warn!(
                        milestone,
                        error = %err,
                        "BackfillTelemetryMilestonesFromClickhouse: could not insert milestone marks"
                    );
                }
            }
        }

        if page_len < 200 {
            break;
        }
    }

    tracing::info!(
        written,
        "BackfillTelemetryMilestonesFromClickhouse: finished"
    );
    Ok(())
}

// ============================================================================
// 17. KeepProductAnalyticsForTheLongestRetention (#197)
// ============================================================================

async fn keep_product_analytics_for_the_longest_retention(
    ctx: ClickHouseMigrationContext<'_>,
) -> Result<(), String> {
    let db = ctx.target.database();
    let cluster = ctx.target.cluster();
    let mut failures = Vec::new();
    for &table in PRODUCT_ANALYTICS_RETENTION_TABLES {
        let step: Result<(), String> = async {
            if !table_exists(ctx, table).await? {
                return Ok(());
            }
            let ttl = ctx
                .baseline
                .find_object(table)
                .and_then(|o| o.ttl_expression())
                .ok_or_else(|| format!("baseline missing TTL for {table}"))?;
            let setting_sql = format!(
                "ALTER TABLE {db}.{table} ON CLUSTER '{cluster}' \
                 MODIFY SETTING materialize_ttl_recalculate_only = 1"
            );
            ctx.client
                .execute_on_server(&setting_sql)
                .await
                .map_err(|err| err.to_string())?;
            let ttl_sql =
                format!("ALTER TABLE {db}.{table} ON CLUSTER '{cluster}' MODIFY TTL {ttl}");
            ctx.client
                .execute_on_server_with_settings(&ttl_sql, &[("mutations_sync", "0")])
                .await
                .map_err(|err| err.to_string())?;
            Ok(())
        }
        .await;
        if let Err(err) = step {
            failures.push(format!("{table}: {err}"));
        }
    }
    if !failures.is_empty() {
        return Err(format!(
            "KeepProductAnalyticsForTheLongestRetention failed: {}",
            failures.join("; ")
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_ch::{ClickHouseBaseline, ReadLimit};

    #[test]
    fn a_read_of_many_projects_that_ran_into_a_limit_is_told_from_one_that_failed() {
        let said = |words: &str| ClickHouseError::Http(words.to_string());
        for too_much in [
            ClickHouseError::TooLarge {
                limit: ReadLimit::Rows,
                message: "This query would read more than 100 million rows.".to_string(),
            },
            ClickHouseError::Timeout("This query took longer than 30 seconds.".to_string()),
            said("Code: 158. DB::Exception: Limit for rows exceeded. (TOO_MANY_ROWS)"),
            said("Code: 307. DB::Exception: Limit for bytes exceeded. (TOO_MANY_BYTES)"),
            said("Code: 159. DB::Exception: Timeout exceeded. (TIMEOUT_EXCEEDED)"),
            said("Code: 160. DB::Exception: Estimated query time is too long. (TOO_SLOW)"),
            said("Code: 241. DB::Exception: Memory limit exceeded. (MEMORY_LIMIT_EXCEEDED)"),
        ] {
            assert!(is_read_too_large(&too_much), "{too_much}");
        }
        let gone = said("Code: 60. DB::Exception: Unknown table. (UNKNOWN_TABLE)");
        assert!(!is_read_too_large(&gone));
    }

    #[test]
    fn embedded_baseline_has_every_pre17_clickhouse_migration_target() -> Result<(), String> {
        let baseline = ClickHouseBaseline::embedded().map_err(|e| e.to_string())?;

        for target in ENTITY_AGG_TARGETS {
            assert!(baseline.find_object(target.dist_table).is_some());
            assert!(baseline.find_object(target.local_table).is_some());
            let mv = baseline
                .find_object(target.mv_name)
                .ok_or_else(|| format!("missing {}", target.mv_name))?;
            assert!(mv.materialized_view_select().is_some());
        }
        for target in STRICT_METRIC_AGG_TARGETS {
            assert!(baseline.find_object(target.dist_table).is_some());
            assert!(baseline.find_object(target.local_table).is_some());
            assert!(baseline.find_object(target.mv_name).is_some());
        }
        for table in MIXED_RETENTION_TABLES {
            let obj = baseline
                .find_object(table)
                .ok_or_else(|| format!("missing {table}"))?;
            assert!(obj.ttl_expression().is_some(), "{table} missing TTL");
        }
        for table in PRODUCT_ANALYTICS_RETENTION_TABLES {
            let obj = baseline
                .find_object(table)
                .ok_or_else(|| format!("missing {table}"))?;
            assert!(obj.ttl_expression().is_some(), "{table} missing TTL");
        }
        for table in ATTRIBUTE_VALUES_INDEX_TABLES {
            let obj = baseline
                .find_object(table)
                .ok_or_else(|| format!("missing {table}"))?;
            assert!(obj.find_skip_index("idx_attribute_values").is_some());
        }
        let span = baseline
            .find_object("SpanItemV3Local")
            .ok_or_else(|| "missing SpanItemV3Local".to_string())?;
        assert!(span
            .find_column_def("isEntrySpan")
            .and_then(|c| c.default_expression())
            .is_some());
        let pa_mv = baseline
            .find_object("RumProductAnalyticsSessionV1_mv")
            .ok_or_else(|| "missing RumProductAnalyticsSessionV1_mv".to_string())?;
        assert!(pa_mv.materialized_view_select().is_some());
        Ok(())
    }

    #[test]
    fn google_secops_severity_repair_sql_matches_ocsf_rules() {
        let sql = google_secops_severity_repair_sql("oneuptime", "oneuptime");
        assert!(sql.contains("SecurityEventItemV1Local"));
        assert!(sql.contains("vendorName = 'Google'"));
        assert!(sql.contains("productName = 'Google SecOps'"));
        assert!(sql.contains("classUid = 2004"));
        assert!(sql.contains("severityId = 0"));
        assert!(sql.contains("score >= 90, 'Critical'"));
        assert!(sql.contains("(ruleLabels|rule_labels)"));
    }

    #[test]
    fn preclustered_table_name_validator_rejects_unsafe_names() {
        assert!(is_valid_preclustered_table_name("LogItemV3_preclustered"));
        assert!(!is_valid_preclustered_table_name("_preclustered"));
        assert!(!is_valid_preclustered_table_name("LogItemV3"));
        assert!(!is_valid_preclustered_table_name("bad;drop_preclustered"));
    }
}
