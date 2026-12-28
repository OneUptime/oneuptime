//! Rust ports of the 13 ClickHouse data migrations introduced in OneUptime
//! `18.0.0`..`18.7.0`.
//!
//! Each migration reads its target DDL (column defaults, codecs, skip indexes,
//! TTL expressions, and materialized view `SELECT` queries) directly from
//! [`ClickHouseBaseline::embedded`] so upgrades converge to the exact schema
//! of a fresh install.

use chrono::{Duration as ChronoDuration, Utc};
use ou_db_ch::{ClickHouseBaseline, ClickHouseClient, ClusterTarget};
use serde_json::Value;
use std::collections::BTreeMap;

/// ClickHouse context passed to the 18.x ClickHouse data migrations.
#[derive(Debug, Clone, Copy)]
pub struct ClickHouseMigrationContext<'a> {
    /// Migration ClickHouse client (configured with `distributed_ddl_task_timeout`).
    pub client: &'a ClickHouseClient,
    /// Embedded ClickHouse baseline (`ou-db-ch/baseline/schema.sql`).
    pub baseline: &'a ClickHouseBaseline,
    /// Target database & cluster (`CLICKHOUSE_DATABASE`, `CLICKHOUSE_CLUSTER_NAME`).
    pub target: &'a ClusterTarget,
}

const METRIC_ROLLUP_VIEWS: &[&str] = &[
    "MetricItemAggMV1m_mv",
    "MetricItemAggMV1mByHostV2_mv",
    "MetricItemAggMV1mByK8sCluster_mv",
    "MetricItemAggMV1mByContainer_mv",
    "MetricItemAggMV1mByService_mv",
    "MetricBaselineHourly_mv",
];

const UNPINNED_DAY_PARTITION_TABLES: &[&str] = &[
    "SpanItemV3Local",
    "ExceptionItemV3Local",
    "ProfileItemV3Local",
    "ProfileSampleItemV3Local",
    "SecurityEventItemV1Local",
    "RumSessionV1Local",
    "KubernetesCostAllocationV1Local",
    "ChangeEventV1Local",
];

const UNPINNED_MONTH_PARTITION_TABLES: &[&str] = &[
    "AuditLogV2Local",
    "MetricItemAggMV1mByServiceLocal",
    "MetricItemAggMV1mByHostV2Local",
    "MetricItemAggMV1mByK8sClusterLocal",
    "MetricItemAggMV1mByContainerLocal",
];

const REPLACED_HISTOGRAM_PROJECTIONS: &[(&str, &str, &str)] = &[
    (
        "LogItemV3Local",
        "proj_severity_histogram",
        "proj_severity_histogram_v2",
    ),
    (
        "SpanItemV3Local",
        "proj_hist_by_minute",
        "proj_hist_by_minute_v2",
    ),
];

const DAY_ROUNDED_NETWORK_TTL_TABLES: &[&str] =
    &["NetworkFlowV1Local", "NetworkTrafficUsageV1Local"];

const SECURITY_SCAN_ARRIVAL_INDEXES: &[(&str, &str)] = &[
    ("LogItemV3Local", "idx_created_at"),
    ("SpanItemV3Local", "idx_created_at"),
    ("NetworkFlowV1Local", "idx_ingested_at"),
];

const KEY_COLUMN_TABLES: &[(&str, &str)] = &[
    ("LogItemV3", "attributeKeys"),
    ("SpanItemV3", "attributeKeys"),
    ("MetricItemV3", "attributeKeys"),
    ("MutableMetricItem", "attributeKeys"),
    ("ExceptionItemV3", "attributeKeys"),
    ("ProfileItemV3", "attributeKeys"),
    ("RumSessionV1", "attributeKeys"),
    ("SecurityEventItemV1", "attributeKeys"),
    ("ChangeEventV1", "attributeKeys"),
    ("KubernetesCostAllocationV1", "labelKeys"),
];

const UNREAD_PROJECTIONS: &[(&str, &str)] = &[
    ("SpanItemV3Local", "proj_trace_by_id"),
    ("ExceptionItemV3Local", "proj_exception_group"),
];

const ATTRIBUTE_MAP_KEYS_INDEX_TABLES: &[&str] = &[
    "LogItemV3Local",
    "SpanItemV3Local",
    "MetricItemV3Local",
    "ExceptionItemV3Local",
];

const COLUMNS_GIVEN_A_CODEC: &[(&str, &[&str])] = &[
    (
        "ExceptionItemV3Local",
        &[
            "primaryEntityType",
            "exceptionType",
            "spanStatusCode",
            "escaped",
            "fingerprint",
            "spanName",
            "release",
        ],
    ),
    (
        "AuditLogV2Local",
        &[
            "resourceType",
            "resourceId",
            "resourceName",
            "rootResourceType",
            "rootResourceId",
            "action",
            "userId",
            "userName",
            "userEmail",
            "apiKeyId",
            "apiKeyName",
            "mcpOAuthGrantId",
            "mcpClientName",
            "workflowId",
            "workflowName",
            "workflowRunAs",
            "workflowRunAsCustomRoleName",
            "workflowRunAsGiverUserId",
            "workflowRunAsGiverApiKeyId",
            "workflowRunAsGiverName",
            "retentionDate",
        ],
    ),
    (
        "NetworkFlowV1Local",
        &[
            "exporterIp",
            "srcPort",
            "dstPort",
            "protocol",
            "inputInterfaceIndex",
            "outputInterfaceIndex",
            "octets",
            "packets",
            "flowEndAt",
            "flowFormat",
            "samplingRate",
            "flowCount",
        ],
    ),
    (
        "KubernetesCostAllocationV1Local",
        &["podName", "nodeName", "providerId"],
    ),
];

/// Runs one of the 13 ClickHouse 18.x data migrations, returning `None` if
/// `name` is not a ClickHouse 18.x migration.
pub async fn run_clickhouse_18x_migration(
    name: &str,
    ctx: ClickHouseMigrationContext<'_>,
) -> Option<Result<(), String>> {
    match name {
        "AddMonitorStepIdToMetricTable" => Some(add_monitor_step_id_to_metric_table(ctx).await),
        "LeaveStaleMarkersOutOfMetricRollups" => {
            Some(leave_stale_markers_out_of_metric_rollups(ctx).await)
        }
        "UnpinDayPartitionsFromLongestRetention" => Some(
            unpin_partitions_from_longest_retention(
                ctx,
                "UnpinDayPartitionsFromLongestRetention",
                UNPINNED_DAY_PARTITION_TABLES,
            )
            .await,
        ),
        "UnpinMonthPartitionsFromLongestRetention" => Some(
            unpin_partitions_from_longest_retention(
                ctx,
                "UnpinMonthPartitionsFromLongestRetention",
                UNPINNED_MONTH_PARTITION_TABLES,
            )
            .await,
        ),
        "DropReplacedHistogramProjections" => Some(drop_replaced_histogram_projections(ctx).await),
        "RoundTtlToDayOnNetworkTrafficTables" => {
            Some(round_ttl_to_day_on_network_traffic_tables(ctx).await)
        }
        "MaterializeSecurityScanArrivalIndexes" => {
            Some(materialize_security_scan_arrival_indexes(ctx).await)
        }
        "DefaultAttributeKeysToMapKeys" => Some(default_attribute_keys_to_map_keys(ctx).await),
        "TightenRumSessionIdBloomFilter" => Some(tighten_rum_session_id_bloom_filter(ctx).await),
        "DropTraceByIdAndExceptionGroupProjections" => {
            Some(drop_trace_by_id_and_exception_group_projections(ctx).await)
        }
        "LetLightweightDeletesRebuildProjections" => {
            Some(let_lightweight_deletes_rebuild_projections(ctx).await)
        }
        "SetMeasuredCodecsOnTelemetryColumns" => {
            Some(set_measured_codecs_on_telemetry_columns(ctx).await)
        }
        "MaterializeAttributeMapKeysIndex" => Some(materialize_attribute_map_keys_index(ctx).await),
        _ => None,
    }
}

pub(crate) fn escape_ch_literal(value: &str) -> String {
    value.replace('\\', "\\\\").replace('\'', "''")
}

pub(crate) fn normalize_expression(expr: &str) -> String {
    expr.chars()
        .filter(|c| !c.is_whitespace() && *c != '(' && *c != ')')
        .collect()
}

pub(crate) fn normalize_codec(codec: &str) -> String {
    let compact: String = codec
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    compact
        .strip_prefix("codec(")
        .and_then(|rest| rest.strip_suffix(')'))
        .map_or(compact.clone(), str::to_string)
}

pub(crate) async fn table_exists(
    ctx: ClickHouseMigrationContext<'_>,
    table: &str,
) -> Result<bool, String> {
    let sql = format!(
        "SELECT count() AS found FROM system.tables WHERE database = '{}' AND name = '{}'",
        escape_ch_literal(ctx.target.database()),
        escape_ch_literal(table)
    );
    let rows = ctx
        .client
        .reading_from_primary()
        .query_json_rows::<Value>(&sql)
        .await
        .map_err(|err| err.to_string())?;
    Ok(json_count(&rows) > 0)
}

fn json_count(rows: &[Value]) -> u64 {
    rows.first()
        .and_then(|row| row.get("found"))
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        })
        .unwrap_or(0)
}

pub(crate) async fn get_column_default(
    ctx: ClickHouseMigrationContext<'_>,
    table: &str,
    column: &str,
) -> Result<Option<(String, String)>, String> {
    let sql = format!(
        "SELECT default_kind, default_expression FROM system.columns \
         WHERE database = '{}' AND table = '{}' AND name = '{}' LIMIT 1",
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
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let kind = row
        .get("default_kind")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let expr = row
        .get("default_expression")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    Ok(Some((kind, expr)))
}

async fn get_projection_names(
    ctx: ClickHouseMigrationContext<'_>,
    table: &str,
) -> Result<Vec<String>, String> {
    let has_sys_proj_rows = ctx
        .client
        .reading_from_primary()
        .query_json_rows::<Value>(
            "SELECT count() AS found FROM system.tables \
             WHERE database = 'system' AND name = 'projections'",
        )
        .await
        .map_err(|err| err.to_string())?;

    if json_count(&has_sys_proj_rows) > 0 {
        let sql = format!(
            "SELECT name FROM system.projections \
             WHERE database = '{}' AND table = '{}' ORDER BY name",
            escape_ch_literal(ctx.target.database()),
            escape_ch_literal(table)
        );
        let rows = ctx
            .client
            .reading_from_primary()
            .query_json_rows::<Value>(&sql)
            .await
            .map_err(|err| err.to_string())?;
        return Ok(rows
            .iter()
            .filter_map(|row| row.get("name").and_then(Value::as_str).map(str::to_string))
            .collect());
    }

    // ClickHouse 24.8 lacks `system.projections`: parse `PROJECTION <name> (` from CREATE TABLE.
    let sql = format!(
        "SELECT create_table_query FROM system.tables \
         WHERE database = '{}' AND name = '{}' LIMIT 1",
        escape_ch_literal(ctx.target.database()),
        escape_ch_literal(table)
    );
    let rows = ctx
        .client
        .reading_from_primary()
        .query_json_rows::<Value>(&sql)
        .await
        .map_err(|err| err.to_string())?;
    let definition = rows
        .first()
        .and_then(|row| row.get("create_table_query"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    Ok(parse_projection_names_from_definition(definition))
}

/// Extracts `PROJECTION <name> (` identifiers from a ClickHouse `CREATE TABLE`
/// statement, skipping single-, double-, and backtick-quoted strings.
pub(crate) fn parse_projection_names_from_definition(definition: &str) -> Vec<String> {
    let bytes = definition.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut names = Vec::new();

    while i < len {
        let b = bytes[i];
        if b == b'\'' || b == b'"' || b == b'`' {
            i = skip_quoted(bytes, i, b);
            continue;
        }
        let at_word_start =
            i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
        if at_word_start
            && definition[i..].starts_with("PROJECTION")
            && i + 10 < len
            && bytes[i + 10].is_ascii_whitespace()
        {
            let mut j = i + 10;
            while j < len && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < len {
                let (name, after_name) = if bytes[j] == b'`' {
                    let end = skip_quoted(bytes, j, b'`');
                    let raw = &definition[j + 1..end.saturating_sub(1)];
                    (raw.replace("``", "`"), end)
                } else if bytes[j].is_ascii_alphabetic() || bytes[j] == b'_' {
                    let start = j;
                    while j < len && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                        j += 1;
                    }
                    (definition[start..j].to_string(), j)
                } else {
                    (String::new(), j)
                };
                if !name.is_empty() {
                    let mut k = after_name;
                    while k < len && bytes[k].is_ascii_whitespace() {
                        k += 1;
                    }
                    if k < len && bytes[k] == b'(' {
                        names.push(name);
                        i = k + 1;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }
    names.sort();
    names
}

fn skip_quoted(bytes: &[u8], start: usize, quote: u8) -> usize {
    let len = bytes.len();
    let mut i = start + 1;
    while i < len {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == quote {
            if i + 1 < len && bytes[i + 1] == quote {
                i += 2;
                continue;
            }
            return i + 1;
        }
        i += 1;
    }
    len
}

async fn add_monitor_step_id_to_metric_table(
    ctx: ClickHouseMigrationContext<'_>,
) -> Result<(), String> {
    let Some(local_obj) = ctx.baseline.find_object("MetricItemV3Local") else {
        return Ok(());
    };
    let Some(col) = local_obj.find_column_def("monitorStepId") else {
        return Ok(());
    };
    let Some(default_expr) = col.default_expression() else {
        return Ok(());
    };
    let db = ctx.target.database();
    let cluster = ctx.target.cluster();
    let mut failures = Vec::new();

    for (table, is_storage) in [("MetricItemV3Local", true), ("MetricItemV3", false)] {
        let step: Result<(), String> = async {
            if !table_exists(ctx, table).await? {
                return Ok(());
            }
            match get_column_default(ctx, table, "monitorStepId").await? {
                None => {
                    let sql = if is_storage {
                        ctx.target.render_add_column(table, col)
                    } else {
                        format!(
                            "ALTER TABLE {db}.{table} ON CLUSTER '{cluster}' \
                             ADD COLUMN IF NOT EXISTS `monitorStepId` String DEFAULT {default_expr}"
                        )
                    };
                    ctx.client
                        .execute_on_server(&sql)
                        .await
                        .map_err(|err| err.to_string())?;
                }
                Some((kind, expr))
                    if kind == "DEFAULT"
                        && normalize_expression(&expr) == normalize_expression(default_expr) => {}
                Some(_) => {
                    let sql = format!(
                        "ALTER TABLE {db}.{table} ON CLUSTER '{cluster}' \
                         MODIFY COLUMN `monitorStepId` DEFAULT {default_expr}"
                    );
                    ctx.client
                        .execute_on_server(&sql)
                        .await
                        .map_err(|err| err.to_string())?;
                }
            }
            Ok(())
        }
        .await;
        if let Err(err) = step {
            tracing::error!(table, error = %err, "AddMonitorStepIdToMetricTable failed");
            failures.push(format!("{table}: {err}"));
        }
    }

    if !failures.is_empty() {
        return Err(format!(
            "AddMonitorStepIdToMetricTable: could not add monitorStepId on {}",
            failures.join("; ")
        ));
    }
    Ok(())
}

async fn leave_stale_markers_out_of_metric_rollups(
    ctx: ClickHouseMigrationContext<'_>,
) -> Result<(), String> {
    let db = ctx.target.database();
    let cluster = ctx.target.cluster();
    for view in METRIC_ROLLUP_VIEWS {
        if !table_exists(ctx, view).await? {
            continue;
        }
        let Some(obj) = ctx.baseline.find_object(view) else {
            return Err(format!(
                "LeaveStaleMarkersOutOfMetricRollups: baseline missing view {view}"
            ));
        };
        let Some(select_raw) = obj.materialized_view_select() else {
            return Err(format!(
                "LeaveStaleMarkersOutOfMetricRollups: baseline view {view} has no SELECT"
            ));
        };
        let select_sql = ctx.target.render_sql(select_raw);
        let alter_sql =
            format!("ALTER TABLE {db}.{view} ON CLUSTER '{cluster}' MODIFY QUERY {select_sql}");
        ctx.client
            .execute_on_server(&alter_sql)
            .await
            .map_err(|err| format!("{view}: {err}"))?;
    }
    Ok(())
}

async fn unpin_partitions_from_longest_retention(
    ctx: ClickHouseMigrationContext<'_>,
    migration_name: &str,
    tables: &[&str],
) -> Result<(), String> {
    let db = ctx.target.database();
    let cluster = ctx.target.cluster();
    let mut failures = Vec::new();

    for table in tables {
        let step: Result<(), String> = async {
            if !table_exists(ctx, table).await? {
                return Ok(());
            }
            let Some(ttl) = ctx
                .baseline
                .find_object(table)
                .and_then(|o| o.ttl_expression())
            else {
                return Err(format!("baseline declares no TTL for {table}"));
            };
            let ttl_sql =
                format!("ALTER TABLE {db}.{table} ON CLUSTER '{cluster}' MODIFY TTL {ttl}");
            ctx.client
                .execute_on_server_with_settings(&ttl_sql, &[("materialize_ttl_after_modify", "0")])
                .await
                .map_err(|err| err.to_string())?;

            let setting_sql = format!(
                "ALTER TABLE {db}.{table} ON CLUSTER '{cluster}' \
                 MODIFY SETTING ttl_only_drop_parts = 0"
            );
            ctx.client
                .execute_on_server(&setting_sql)
                .await
                .map_err(|err| err.to_string())?;
            Ok(())
        }
        .await;
        if let Err(err) = step {
            tracing::error!(table, error = %err, "{migration_name} failed");
            failures.push(format!("{table}: {err}"));
        }
    }

    if !failures.is_empty() {
        return Err(format!(
            "{migration_name}: could not change {}",
            failures.join("; ")
        ));
    }
    Ok(())
}

async fn drop_replaced_histogram_projections(
    ctx: ClickHouseMigrationContext<'_>,
) -> Result<(), String> {
    let db = ctx.target.database();
    let cluster = ctx.target.cluster();
    let mut failures = Vec::new();

    for &(table, old_name, replaced_by) in REPLACED_HISTOGRAM_PROJECTIONS {
        let step: Result<(), String> = async {
            if !table_exists(ctx, table).await? {
                return Ok(());
            }
            let projections = get_projection_names(ctx, table).await?;
            if !projections.iter().any(|p| p == old_name) {
                return Ok(());
            }
            if !projections.iter().any(|p| p == replaced_by) {
                tracing::warn!(
                    table,
                    old_name,
                    replaced_by,
                    "DropReplacedHistogramProjections: replacement missing, keeping old projection"
                );
                return Ok(());
            }
            let sql = format!(
                "ALTER TABLE {db}.{table} ON CLUSTER '{cluster}' DROP PROJECTION IF EXISTS {old_name}"
            );
            ctx.client
                .execute_on_server_with_settings(&sql, &[("alter_sync", "0")])
                .await
                .map_err(|err| err.to_string())?;
            Ok(())
        }
        .await;
        if let Err(err) = step {
            tracing::error!(table, error = %err, "DropReplacedHistogramProjections failed");
            failures.push(format!("{table}: {err}"));
        }
    }

    if !failures.is_empty() {
        return Err(format!(
            "DropReplacedHistogramProjections: could not drop from {}",
            failures.join("; ")
        ));
    }
    Ok(())
}

async fn round_ttl_to_day_on_network_traffic_tables(
    ctx: ClickHouseMigrationContext<'_>,
) -> Result<(), String> {
    let db = ctx.target.database();
    let cluster = ctx.target.cluster();
    let mut failures = Vec::new();

    for table in DAY_ROUNDED_NETWORK_TTL_TABLES {
        let step: Result<(), String> = async {
            if !table_exists(ctx, table).await? {
                return Ok(());
            }
            let Some(ttl) = ctx
                .baseline
                .find_object(table)
                .and_then(|o| o.ttl_expression())
            else {
                return Err(format!("baseline declares no TTL for {table}"));
            };
            let sql = format!("ALTER TABLE {db}.{table} ON CLUSTER '{cluster}' MODIFY TTL {ttl}");
            ctx.client
                .execute_on_server_with_settings(&sql, &[("materialize_ttl_after_modify", "0")])
                .await
                .map_err(|err| err.to_string())?;
            Ok(())
        }
        .await;
        if let Err(err) = step {
            tracing::error!(table, error = %err, "RoundTtlToDayOnNetworkTrafficTables failed");
            failures.push(format!("{table}: {err}"));
        }
    }

    if !failures.is_empty() {
        return Err(format!(
            "RoundTtlToDayOnNetworkTrafficTables: could not round the TTL of {}",
            failures.join("; ")
        ));
    }
    Ok(())
}

pub(crate) fn built_partition_ids_around(now: chrono::DateTime<Utc>) -> Vec<String> {
    (-2..=1)
        .map(|day| {
            (now + ChronoDuration::days(day))
                .format("%Y%m%d")
                .to_string()
        })
        .collect()
}

async fn materialize_security_scan_arrival_indexes(
    ctx: ClickHouseMigrationContext<'_>,
) -> Result<(), String> {
    let db = ctx.target.database();
    let cluster = ctx.target.cluster();
    let partition_ids = built_partition_ids_around(Utc::now());
    let mut failures = Vec::new();

    for &(table, index_name) in SECURITY_SCAN_ARRIVAL_INDEXES {
        let Some(index_def) = ctx
            .baseline
            .find_object(table)
            .and_then(|o| o.find_skip_index(index_name))
        else {
            continue;
        };
        let step: Result<(), String> = async {
            if !table_exists(ctx, table).await? {
                return Ok(());
            }
            let add_sql = ctx.target.render_add_index(table, index_def);
            ctx.client
                .execute_on_server(&add_sql)
                .await
                .map_err(|err| err.to_string())?;

            for pid in &partition_ids {
                let mat_sql = format!(
                    "ALTER TABLE {db}.{table} ON CLUSTER '{cluster}' \
                     MATERIALIZE INDEX {index_name} IN PARTITION ID '{pid}'"
                );
                ctx.client
                    .execute_on_server_with_settings(&mat_sql, &[("mutations_sync", "0")])
                    .await
                    .map_err(|err| err.to_string())?;
            }
            Ok(())
        }
        .await;
        if let Err(err) = step {
            tracing::error!(table, index_name, error = %err, "MaterializeSecurityScanArrivalIndexes failed");
            failures.push(format!("{index_name} on {table}: {err}"));
        }
    }

    if !failures.is_empty() {
        return Err(format!(
            "MaterializeSecurityScanArrivalIndexes: could not build {}",
            failures.join("; ")
        ));
    }
    Ok(())
}

async fn default_attribute_keys_to_map_keys(
    ctx: ClickHouseMigrationContext<'_>,
) -> Result<(), String> {
    let db = ctx.target.database();
    let cluster = ctx.target.cluster();
    let mut failures = Vec::new();

    for &(dist_table, col_name) in KEY_COLUMN_TABLES {
        let local_table = format!("{dist_table}Local");
        let Some(local_obj) = ctx.baseline.find_object(&local_table) else {
            continue;
        };
        let Some(col) = local_obj.find_column_def(col_name) else {
            continue;
        };
        let Some(default_expr) = col.default_expression() else {
            continue;
        };

        for (table, is_storage) in [(local_table.as_str(), true), (dist_table, false)] {
            let step: Result<(), String> = async {
                if !table_exists(ctx, table).await? {
                    return Ok(());
                }
                match get_column_default(ctx, table, col_name).await? {
                    None => {
                        let sql = if is_storage {
                            ctx.target.render_add_column(table, col)
                        } else {
                            format!(
                                "ALTER TABLE {db}.{table} ON CLUSTER '{cluster}' \
                                 ADD COLUMN IF NOT EXISTS `{col_name}` Array(String) DEFAULT {default_expr}"
                            )
                        };
                        ctx.client
                            .execute_on_server(&sql)
                            .await
                            .map_err(|err| err.to_string())?;
                    }
                    Some((kind, expr))
                        if kind == "DEFAULT"
                            && normalize_expression(&expr)
                                == normalize_expression(default_expr) => {}
                    Some(_) => {
                        let sql = format!(
                            "ALTER TABLE {db}.{table} ON CLUSTER '{cluster}' \
                             MODIFY COLUMN `{col_name}` DEFAULT {default_expr}"
                        );
                        ctx.client
                            .execute_on_server(&sql)
                            .await
                            .map_err(|err| err.to_string())?;
                    }
                }
                Ok(())
            }
            .await;
            if let Err(err) = step {
                tracing::error!(table, col_name, error = %err, "DefaultAttributeKeysToMapKeys failed");
                failures.push(format!("{table}: {err}"));
            }
        }
    }

    if !failures.is_empty() {
        return Err(format!(
            "DefaultAttributeKeysToMapKeys: could not set the DEFAULT on {}",
            failures.join("; ")
        ));
    }
    Ok(())
}

async fn tighten_rum_session_id_bloom_filter(
    ctx: ClickHouseMigrationContext<'_>,
) -> Result<(), String> {
    let table = "RumSessionV1Local";
    let index_name = "idx_session_id_v2";
    let Some(index_def) = ctx
        .baseline
        .find_object(table)
        .and_then(|o| o.find_skip_index(index_name))
    else {
        return Ok(());
    };
    if !table_exists(ctx, table).await? {
        return Ok(());
    }
    let add_sql = ctx.target.render_add_index(table, index_def);
    ctx.client
        .execute_on_server(&add_sql)
        .await
        .map_err(|err| format!("TightenRumSessionIdBloomFilter: {err}"))?;
    let mat_sql = format!(
        "ALTER TABLE {}.{table} ON CLUSTER '{}' MATERIALIZE INDEX {index_name}",
        ctx.target.database(),
        ctx.target.cluster()
    );
    ctx.client
        .execute_on_server_with_settings(&mat_sql, &[("mutations_sync", "0")])
        .await
        .map_err(|err| format!("TightenRumSessionIdBloomFilter: {err}"))?;
    Ok(())
}

async fn drop_trace_by_id_and_exception_group_projections(
    ctx: ClickHouseMigrationContext<'_>,
) -> Result<(), String> {
    let db = ctx.target.database();
    let cluster = ctx.target.cluster();
    let mut failures = Vec::new();

    for &(table, proj_name) in UNREAD_PROJECTIONS {
        let step: Result<(), String> = async {
            if !table_exists(ctx, table).await? {
                return Ok(());
            }
            let projections = get_projection_names(ctx, table).await?;
            if !projections.iter().any(|p| p == proj_name) {
                return Ok(());
            }
            let sql = format!(
                "ALTER TABLE {db}.{table} ON CLUSTER '{cluster}' DROP PROJECTION IF EXISTS {proj_name}"
            );
            ctx.client
                .execute_on_server_with_settings(&sql, &[("alter_sync", "0")])
                .await
                .map_err(|err| err.to_string())?;
            Ok(())
        }
        .await;
        if let Err(err) = step {
            tracing::error!(table, proj_name, error = %err, "DropTraceByIdAndExceptionGroupProjections failed");
            failures.push(format!("{table}: {err}"));
        }
    }

    if !failures.is_empty() {
        return Err(format!(
            "DropTraceByIdAndExceptionGroupProjections: could not drop from {}",
            failures.join("; ")
        ));
    }
    Ok(())
}

async fn let_lightweight_deletes_rebuild_projections(
    ctx: ClickHouseMigrationContext<'_>,
) -> Result<(), String> {
    let setting_rows = ctx
        .client
        .reading_from_primary()
        .query_json_rows::<Value>(
            "SELECT count() AS found FROM system.merge_tree_settings \
             WHERE name = 'lightweight_mutation_projection_mode'",
        )
        .await
        .map_err(|err| err.to_string())?;
    if json_count(&setting_rows) == 0 {
        return Ok(());
    }

    let db = ctx.target.database();
    let cluster = ctx.target.cluster();
    let mut failures = Vec::new();
    for obj in ctx.baseline.objects() {
        if !obj.is_storage_table() || obj.projections().is_empty() {
            continue;
        }
        let table = obj.name();
        let step: Result<(), String> = async {
            if !table_exists(ctx, table).await? {
                return Ok(());
            }
            let sql = format!(
                "ALTER TABLE {db}.{table} ON CLUSTER '{cluster}' \
                 MODIFY SETTING lightweight_mutation_projection_mode = 'rebuild'"
            );
            ctx.client
                .execute_on_server(&sql)
                .await
                .map_err(|err| err.to_string())?;
            Ok(())
        }
        .await;
        if let Err(err) = step {
            tracing::error!(table, error = %err, "LetLightweightDeletesRebuildProjections failed");
            failures.push(format!("{table}: {err}"));
        }
    }

    if !failures.is_empty() {
        return Err(format!(
            "LetLightweightDeletesRebuildProjections: could not set {}",
            failures.join("; ")
        ));
    }
    Ok(())
}

/// Computes the exact `(storage_table, column, codec)` list from the baseline.
pub(crate) fn measured_codec_changes(baseline: &ClickHouseBaseline) -> Vec<(&str, &str, &str)> {
    let mut changes = Vec::new();
    for obj in baseline.objects() {
        if !obj.is_storage_table() {
            continue;
        }
        if let Some(codec) = obj.find_column_def("createdAt").and_then(|c| c.codec()) {
            changes.push((obj.name(), "createdAt", codec));
        }
    }
    for &(table, columns) in COLUMNS_GIVEN_A_CODEC {
        let Some(obj) = baseline.find_object(table) else {
            continue;
        };
        for &col in columns {
            if let Some(codec) = obj.find_column_def(col).and_then(|c| c.codec()) {
                changes.push((obj.name(), col, codec));
            }
        }
    }
    changes
}

async fn set_measured_codecs_on_telemetry_columns(
    ctx: ClickHouseMigrationContext<'_>,
) -> Result<(), String> {
    let db = ctx.target.database();
    let cluster = ctx.target.cluster();
    let mut by_table: BTreeMap<&str, Vec<(&str, &str)>> = BTreeMap::new();
    for (table, col, codec) in measured_codec_changes(ctx.baseline) {
        by_table.entry(table).or_default().push((col, codec));
    }

    let mut failures = Vec::new();
    for (table, changes) in by_table {
        let step: Result<(), String> = async {
            if !table_exists(ctx, table).await? {
                return Ok(());
            }
            let sql = format!(
                "SELECT name, compression_codec AS codec FROM system.columns \
                 WHERE database = '{}' AND table = '{}'",
                escape_ch_literal(db),
                escape_ch_literal(table)
            );
            let rows = ctx
                .client
                .reading_from_primary()
                .query_json_rows::<Value>(&sql)
                .await
                .map_err(|err| err.to_string())?;
            let current_codecs: BTreeMap<String, String> = rows
                .iter()
                .filter_map(|row| {
                    let name = row.get("name")?.as_str()?.to_string();
                    let codec = row
                        .get("codec")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    Some((name, codec))
                })
                .collect();

            for (col, want_codec) in changes {
                let Some(current) = current_codecs.get(col) else {
                    continue;
                };
                if normalize_codec(current) == normalize_codec(want_codec) {
                    continue;
                }
                let alter = format!(
                    "ALTER TABLE {db}.{table} ON CLUSTER '{cluster}' \
                     MODIFY COLUMN `{col}` CODEC({want_codec})"
                );
                ctx.client
                    .execute_on_server(&alter)
                    .await
                    .map_err(|err| err.to_string())?;
            }
            Ok(())
        }
        .await;
        if let Err(err) = step {
            tracing::error!(table, error = %err, "SetMeasuredCodecsOnTelemetryColumns failed");
            failures.push(format!("{table}: {err}"));
        }
    }

    if !failures.is_empty() {
        return Err(format!(
            "SetMeasuredCodecsOnTelemetryColumns: could not set the codecs of {}",
            failures.join("; ")
        ));
    }
    Ok(())
}

async fn materialize_attribute_map_keys_index(
    ctx: ClickHouseMigrationContext<'_>,
) -> Result<(), String> {
    let db = ctx.target.database();
    let cluster = ctx.target.cluster();
    let index_name = "idx_attribute_map_keys";
    let mut failures = Vec::new();

    for table in ATTRIBUTE_MAP_KEYS_INDEX_TABLES {
        let Some(index_def) = ctx
            .baseline
            .find_object(table)
            .and_then(|o| o.find_skip_index(index_name))
        else {
            continue;
        };
        let step: Result<(), String> = async {
            if !table_exists(ctx, table).await? {
                return Ok(());
            }
            let add_sql = ctx.target.render_add_index(table, index_def);
            ctx.client
                .execute_on_server(&add_sql)
                .await
                .map_err(|err| err.to_string())?;
            let mat_sql = format!(
                "ALTER TABLE {db}.{table} ON CLUSTER '{cluster}' MATERIALIZE INDEX {index_name}"
            );
            ctx.client
                .execute_on_server_with_settings(&mat_sql, &[("mutations_sync", "0")])
                .await
                .map_err(|err| err.to_string())?;
            Ok(())
        }
        .await;
        if let Err(err) = step {
            tracing::error!(table, error = %err, "MaterializeAttributeMapKeysIndex failed");
            failures.push(format!("{table}: {err}"));
        }
    }

    if !failures.is_empty() {
        return Err(format!(
            "MaterializeAttributeMapKeysIndex: could not build {index_name} on {}",
            failures.join("; ")
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn embedded_clickhouse_baseline_has_every_18x_migration_target(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let baseline = ClickHouseBaseline::embedded()?;

        // AddMonitorStepIdToMetricTable
        let metric_local = baseline
            .find_object("MetricItemV3Local")
            .ok_or("MetricItemV3Local missing")?;
        let step_col = metric_local
            .find_column_def("monitorStepId")
            .ok_or("monitorStepId missing")?;
        assert_eq!(
            step_col.default_expression(),
            Some("attributes['monitorStepId']")
        );

        // LeaveStaleMarkersOutOfMetricRollups
        for view in METRIC_ROLLUP_VIEWS {
            let obj = baseline.find_object(view).ok_or(*view)?;
            let select = obj.materialized_view_select().ok_or(*view)?;
            assert!(select.starts_with("SELECT"));
        }

        // UnpinDay / UnpinMonth / RoundTtl
        for table in UNPINNED_DAY_PARTITION_TABLES
            .iter()
            .chain(UNPINNED_MONTH_PARTITION_TABLES)
            .chain(DAY_ROUNDED_NETWORK_TTL_TABLES)
        {
            let obj = baseline.find_object(table).ok_or(*table)?;
            assert!(
                obj.ttl_expression().is_some(),
                "{table} missing TTL in baseline"
            );
        }

        // MaterializeSecurityScanArrivalIndexes
        for &(table, idx) in SECURITY_SCAN_ARRIVAL_INDEXES {
            let obj = baseline.find_object(table).ok_or(table)?;
            assert!(
                obj.find_skip_index(idx).is_some(),
                "{table}.{idx} missing in baseline"
            );
        }

        // DefaultAttributeKeysToMapKeys
        for &(dist, col) in KEY_COLUMN_TABLES {
            let local = format!("{dist}Local");
            let obj = baseline.find_object(&local).ok_or(local)?;
            let col_def = obj.find_column_def(col).ok_or(col)?;
            assert!(
                col_def.default_expression().is_some(),
                "{dist}.{col} missing DEFAULT"
            );
        }

        // TightenRumSessionIdBloomFilter
        let rum = baseline
            .find_object("RumSessionV1Local")
            .ok_or("RumSessionV1Local missing")?;
        assert!(rum.find_skip_index("idx_session_id_v2").is_some());

        // MaterializeAttributeMapKeysIndex
        for table in ATTRIBUTE_MAP_KEYS_INDEX_TABLES {
            let obj = baseline.find_object(table).ok_or(*table)?;
            assert!(obj.find_skip_index("idx_attribute_map_keys").is_some());
        }

        // SetMeasuredCodecsOnTelemetryColumns
        let codecs = measured_codec_changes(baseline);
        assert!(
            codecs.len() >= 60,
            "expected >= 60 codec changes, got {}",
            codecs.len()
        );
        Ok(())
    }

    #[test]
    fn parses_projection_names_from_create_table_skipping_quotes() {
        let def = r#"
CREATE TABLE oneuptime.SpanItemV3Local
(
    `note` String COMMENT 'PROJECTION fake_in_comment (SELECT 1)',
    PROJECTION proj_agg_by_service (SELECT serviceId GROUP BY serviceId),
    PROJECTION `proj_hist_by_minute_v2` (SELECT time)
)
ENGINE = ReplicatedMergeTree
"#;
        assert_eq!(
            parse_projection_names_from_definition(def),
            vec!["proj_agg_by_service", "proj_hist_by_minute_v2"]
        );
    }

    #[test]
    fn normalizes_codecs_and_partition_ids() {
        assert_eq!(
            normalize_codec("CODEC(DoubleDelta, ZSTD(1))"),
            "doubledelta,zstd(1)"
        );
        assert_eq!(normalize_codec("ZSTD(1)"), "zstd(1)");

        let now = Utc
            .with_ymd_and_hms(2026, 6, 15, 12, 0, 0)
            .single()
            .unwrap_or_else(Utc::now);
        assert_eq!(
            built_partition_ids_around(now),
            vec!["20260613", "20260614", "20260615", "20260616"]
        );
    }
}
