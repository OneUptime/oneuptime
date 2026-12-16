//! `MutableMetricItem` name routing and ClickHouse write/tombstone helpers
//! (`packages/Common/Server/Services/MutableMetricService.ts`,
//! `packages/Common/Server/Utils/Measurement/MeasurementMetricWriter.ts`).
//!
//! Incident, alert, and scheduled-maintenance time-series metrics (`oneuptime.incident.*`,
//! `oneuptime.alert.*`, `oneuptime.scheduled-maintenance.*`) live in ClickHouse's
//! `MutableMetricItem` (`ReplicatedReplacingMergeTree(version)`) table so recomputed
//! measurements (MTTA, MTTR, durations, counts) can be updated or tombstoned without
//! leaving stale values behind.

use crate::client::{ClickHouseClient, ClickHouseError};
use crate::settings::QuerySettings;
use crate::statement::{
    format_clickhouse_datetime, format_clickhouse_datetime64, ChParamType, ParamOptions, Statement,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Exact metric name prefixes stored in ClickHouse `MutableMetricItem`
/// (`MutableMetricService.mutableMetricNamePrefixes`).
///
/// Note: `oneuptime.slo.*` and `oneuptime.monitor.*` are append-only in `MetricItemV3`,
/// NOT `MutableMetricItem`.
pub const MUTABLE_METRIC_NAME_PREFIXES: &[&str] = &[
    "oneuptime.incident.",
    "oneuptime.alert.",
    "oneuptime.scheduled-maintenance.",
];

/// Default retention days for mutable measurement metrics (`DEFAULT_METRIC_RETENTION_IN_DAYS`).
pub const DEFAULT_MUTABLE_METRIC_RETENTION_DAYS: i64 = 180;

/// Returns `true` when `metric_name` belongs in ClickHouse `MutableMetricItem`
/// (`MutableMetricService.isMutableMetricName`).
pub fn is_mutable_metric_name(metric_name: &str) -> bool {
    !metric_name.is_empty()
        && MUTABLE_METRIC_NAME_PREFIXES
            .iter()
            .any(|prefix| metric_name.starts_with(prefix))
}

/// Returns `true` when `names` is non-empty and every name matches [`is_mutable_metric_name`].
pub fn all_mutable_metric_names(names: &[String]) -> bool {
    !names.is_empty() && names.iter().all(|n| is_mutable_metric_name(n))
}

/// Generates a strictly monotonic microsecond-resolution version for `MutableMetricItem`
/// (`Date.now() * 1000 + subms` guaranteed monotonic within process).
pub fn next_mutable_metric_version() -> u64 {
    static LAST_VERSION: AtomicU64 = AtomicU64::new(0);
    let micros = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(1);
    let mut prev = LAST_VERSION.load(Ordering::Relaxed);
    loop {
        let next = micros.max(prev.saturating_add(1));
        match LAST_VERSION.compare_exchange_weak(prev, next, Ordering::SeqCst, Ordering::Relaxed) {
            Ok(_) => return next,
            Err(observed) => prev = observed,
        }
    }
}

/// One metric point written into ClickHouse `MutableMetricItem`.
#[derive(Debug, Clone)]
pub struct MutableMetricPoint {
    /// Metric name (e.g. `oneuptime.incident.time-to-acknowledge`).
    pub name: String,
    /// Stable point identifier within `(projectId, name, primaryEntityType, primaryEntityId)`
    /// (e.g. `measurement:<measurementId>` or `incident:<incidentId>`).
    pub metric_point_id: String,
    /// Metric point type (`"Sum"` or `"Gauge"`, defaults to `"Sum"`).
    pub metric_point_type: String,
    /// Point timestamp.
    pub time: DateTime<Utc>,
    /// Numeric value.
    pub value: f64,
    /// String attributes map.
    pub attributes: BTreeMap<String, String>,
}

/// Inserts live points into `MutableMetricItem` with a monotonic `version`.
pub async fn insert_mutable_metric_points(
    client: &ClickHouseClient,
    project_id: &str,
    primary_entity_type: &str,
    primary_entity_id: &str,
    points: &[MutableMetricPoint],
    retention_days: i64,
) -> Result<usize, ClickHouseError> {
    if points.is_empty() {
        return Ok(0);
    }
    let now = Utc::now();
    let effective_retention = if retention_days > 0 {
        retention_days
    } else {
        DEFAULT_MUTABLE_METRIC_RETENTION_DAYS
    };
    let retention_dt = format_clickhouse_datetime(now + ChronoDuration::days(effective_retention));
    let created_at = format_clickhouse_datetime(now);

    let mut payload = Vec::with_capacity(points.len().saturating_mul(256));
    let mut written = 0usize;
    for pt in points {
        if !pt.value.is_finite() || pt.name.is_empty() || pt.metric_point_id.is_empty() {
            continue;
        }
        let version = next_mutable_metric_version();
        let time_ns = pt.time.timestamp_nanos_opt().unwrap_or(0).max(0) as u64;
        let attr_keys: Vec<&String> = pt.attributes.keys().collect();
        let row = json!({
            "_id": format!("{}-{}-{}", primary_entity_id, pt.metric_point_id, version),
            "createdAt": created_at,
            "projectId": project_id,
            "primaryEntityId": primary_entity_id,
            "primaryEntityType": primary_entity_type,
            "name": pt.name,
            "metricPointId": pt.metric_point_id,
            "metricPointType": if pt.metric_point_type.is_empty() { "Sum" } else { pt.metric_point_type.as_str() },
            "time": format_clickhouse_datetime64(pt.time),
            "timeUnixNano": time_ns,
            "attributes": pt.attributes,
            "attributeKeys": attr_keys,
            "value": pt.value,
            "version": version,
            "isDeleted": false,
            "retentionDate": retention_dt,
        });
        serde_json::to_writer(&mut payload, &row)
            .map_err(|e| ClickHouseError::Protocol(e.to_string()))?;
        payload.push(b'\n');
        written += 1;
    }

    if written > 0 {
        client
            .insert_json_each_row_bytes("MutableMetricItem", &payload)
            .await?;
    }
    Ok(written)
}

/// Replaces the active `MutableMetricItem` points for one entity across `managed_metric_names`
/// (`MutableMetricService.replaceEntityMetrics`), writing tombstones (`isDeleted = true`) for
/// any previously live `(name, metricPointId)` no longer in `new_points`.
pub async fn replace_entity_mutable_metrics(
    client: &ClickHouseClient,
    project_id: &str,
    primary_entity_type: &str,
    primary_entity_id: &str,
    managed_metric_names: &[String],
    new_points: &[MutableMetricPoint],
    retention_days: i64,
) -> Result<usize, ClickHouseError> {
    if managed_metric_names.is_empty() && new_points.is_empty() {
        return Ok(0);
    }

    let mut all_names: Vec<String> = managed_metric_names.to_vec();
    for pt in new_points {
        if !all_names.contains(&pt.name) {
            all_names.push(pt.name.clone());
        }
    }

    // Query currently live `(name, metricPointId)` for this entity so stale ones get tombstoned.
    let mut existing_live: HashSet<(String, String)> = HashSet::new();
    if !all_names.is_empty() {
        let mut stmt = Statement::from_sql(
            "SELECT name, metricPointId FROM (\
             SELECT name, metricPointId, argMax(isDeleted, version) AS isDeleted \
             FROM ",
        );
        stmt.push_identifier(client.database());
        stmt.push_sql(".MutableMetricItem WHERE projectId = ");
        stmt.push_param(ChParamType::String, project_id.to_string());
        stmt.push_sql(" AND primaryEntityType = ");
        stmt.push_param(ChParamType::String, primary_entity_type.to_string());
        stmt.push_sql(" AND primaryEntityId = ");
        stmt.push_param(ChParamType::String, primary_entity_id.to_string());
        stmt.push_sql(" AND name IN ");
        stmt.push_text_array_param(&all_names, ParamOptions::plain());
        stmt.push_sql(" GROUP BY name, metricPointId) WHERE isDeleted = false");

        if let Ok(rows) = client
            .query_statement_json_values(&stmt, &QuerySettings::interactive())
            .await
        {
            for r in rows {
                if let (Some(n), Some(pid)) = (
                    r.get("name").and_then(Value::as_str),
                    r.get("metricPointId").and_then(Value::as_str),
                ) {
                    existing_live.insert((n.to_string(), pid.to_string()));
                }
            }
        }
    }

    let incoming_keys: HashSet<(String, String)> = new_points
        .iter()
        .map(|p| (p.name.clone(), p.metric_point_id.clone()))
        .collect();

    let now = Utc::now();
    let effective_retention = if retention_days > 0 {
        retention_days
    } else {
        DEFAULT_MUTABLE_METRIC_RETENTION_DAYS
    };
    let retention_dt = format_clickhouse_datetime(now + ChronoDuration::days(effective_retention));
    let created_at = format_clickhouse_datetime(now);

    let mut payload = Vec::new();
    let mut written = 0usize;

    // 1. Tombstone removed points (`isDeleted = true`, `value = 0`, `attributes = {}`).
    for (name, point_id) in existing_live {
        if incoming_keys.contains(&(name.clone(), point_id.clone())) {
            continue;
        }
        let version = next_mutable_metric_version();
        let time_ns = now.timestamp_nanos_opt().unwrap_or(0).max(0) as u64;
        let tombstone = json!({
            "_id": format!("{}-{}-del-{}", primary_entity_id, point_id, version),
            "createdAt": created_at,
            "projectId": project_id,
            "primaryEntityId": primary_entity_id,
            "primaryEntityType": primary_entity_type,
            "name": name,
            "metricPointId": point_id,
            "metricPointType": "Sum",
            "time": format_clickhouse_datetime64(now),
            "timeUnixNano": time_ns,
            "attributes": {},
            "attributeKeys": [],
            "value": 0.0,
            "version": version,
            "isDeleted": true,
            "retentionDate": retention_dt,
        });
        serde_json::to_writer(&mut payload, &tombstone)
            .map_err(|e| ClickHouseError::Protocol(e.to_string()))?;
        payload.push(b'\n');
        written += 1;
    }

    // 2. Write fresh live points.
    for pt in new_points {
        if !pt.value.is_finite() || pt.name.is_empty() || pt.metric_point_id.is_empty() {
            continue;
        }
        let version = next_mutable_metric_version();
        let time_ns = pt.time.timestamp_nanos_opt().unwrap_or(0).max(0) as u64;
        let attr_keys: Vec<&String> = pt.attributes.keys().collect();
        let row = json!({
            "_id": format!("{}-{}-{}", primary_entity_id, pt.metric_point_id, version),
            "createdAt": created_at,
            "projectId": project_id,
            "primaryEntityId": primary_entity_id,
            "primaryEntityType": primary_entity_type,
            "name": pt.name,
            "metricPointId": pt.metric_point_id,
            "metricPointType": if pt.metric_point_type.is_empty() { "Sum" } else { pt.metric_point_type.as_str() },
            "time": format_clickhouse_datetime64(pt.time),
            "timeUnixNano": time_ns,
            "attributes": pt.attributes,
            "attributeKeys": attr_keys,
            "value": pt.value,
            "version": version,
            "isDeleted": false,
            "retentionDate": retention_dt,
        });
        serde_json::to_writer(&mut payload, &row)
            .map_err(|e| ClickHouseError::Protocol(e.to_string()))?;
        payload.push(b'\n');
        written += 1;
    }

    if written > 0 {
        client
            .insert_json_each_row_bytes("MutableMetricItem", &payload)
            .await?;
    }
    Ok(written)
}
