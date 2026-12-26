//! The metric rows Data Observability's checks write, as Node's checks build
//! them (`buildDataProductMetricRow`, `buildPipelineMetricRow`,
//! `buildReconciliationMetricRow`, `buildBiRefreshMetricRow`): one gauge row of
//! the `Metric` table per value, tagged with the record it is about, stamped
//! with the moment it is as of and kept for the server's monitor metric
//! retention.
//!
//! A check writes its rows a project at a time ([`write_metric_rows`]): the
//! rows to ClickHouse (`MetricService.insertJsonRows`), then the metric names
//! to the project's metric catalog (`TelemetryUtil.indexMetricNameServiceNameMap`),
//! which logs what fails and never fails the check.

use crate::data_observability::js::json_number;
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_cache::ValkeyCacheBackend;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::PgService;
use ou_telemetry::metric_catalog::{index_metric_name_service_name_map, MetricTypeEntry};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

/// The most rows one insert carries where a check cuts them (`5_000`).
pub const METRIC_ROWS_PER_INSERT: usize = 5_000;

/// A metric a check writes, as the project's metric catalog lists it: its
/// name, what it says and its unit (Node's `*_METRICS` definitions).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MetricDefinition {
    /// The metric's name.
    pub name: &'static str,
    /// What it says.
    pub description: &'static str,
    /// Its unit: `""` for a count or a flag.
    pub unit: &'static str,
}

/// One gauge value of a record, at a moment.
#[derive(Debug, Clone, PartialEq)]
pub struct MetricValue<'a> {
    /// The project the record is in.
    pub project_id: Uuid,
    /// The record the value is about (`primaryEntityId`).
    pub entity_id: Uuid,
    /// The record's kind (`primaryEntityType`, Node's `ServiceType`).
    pub entity_type: &'static str,
    /// The metric's name.
    pub metric_name: &'a str,
    /// The attributes the row is tagged with.
    pub attributes: BTreeMap<String, String>,
    /// The value.
    pub value: f64,
    /// The moment it is as of.
    pub at: DateTime<Utc>,
    /// How many days the row is kept (`MonitorMetricUtil.getRetentionDays`).
    pub retention_days: i64,
}

/// A moment as ClickHouse's `DateTime` text, in UTC (`OneUptimeDate.toClickhouseDateTime`).
pub fn clickhouse_date_time(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S").to_string()
}

/// A moment in nanoseconds since the epoch, as Node writes it: its
/// milliseconds times a million (`OneUptimeDate.toUnixNano`), as text.
pub fn unix_nano_text(at: DateTime<Utc>) -> String {
    (i128::from(at.timestamp_millis()) * 1_000_000).to_string()
}

/// The row of `value`, with the keys and values Node's checks write: a gauge,
/// no counter semantics, no histogram, its attribute keys in order, and
/// `retentionDate` the moment plus the retention.
pub fn build_metric_row(value: &MetricValue<'_>) -> Value {
    let time = clickhouse_date_time(value.at);
    let attribute_keys: Vec<&String> = value.attributes.keys().collect();
    let attributes: Map<String, Value> = value
        .attributes
        .iter()
        .map(|(key, text)| (key.clone(), Value::String(text.clone())))
        .collect();
    json!({
        "_id": Uuid::now_v7().to_string(),
        "createdAt": time,
        "projectId": value.project_id.to_string(),
        "primaryEntityId": value.entity_id.to_string(),
        "primaryEntityType": value.entity_type,
        "name": value.metric_name,
        "aggregationTemporality": null,
        "metricPointType": "Gauge",
        "time": time,
        "startTime": null,
        "timeUnixNano": unix_nano_text(value.at),
        "startTimeUnixNano": null,
        "attributes": attributes,
        "attributeKeys": attribute_keys,
        "isMonotonic": null,
        "count": null,
        "sum": null,
        "min": null,
        "max": null,
        "bucketCounts": [],
        "explicitBounds": [],
        "value": json_number(value.value),
        "retentionDate": clickhouse_date_time(value.at + Duration::days(value.retention_days)),
    })
}

/// Makes `row` one as of `at`. How long it is kept stays as it was.
pub(super) fn set_row_time(row: &mut Value, at: DateTime<Utc>) {
    if let Some(fields) = row.as_object_mut() {
        fields.insert("time".to_string(), json!(clickhouse_date_time(at)));
        fields.insert("timeUnixNano".to_string(), json!(unix_nano_text(at)));
    }
}

/// Why a project's metric rows were not written.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct MetricWriteError(pub String);

/// Where a check's metric rows go: ClickHouse's `Metric` table, and the
/// project's metric catalog.
#[async_trait]
pub trait MetricRowsWriter: Send + Sync + fmt::Debug {
    /// Inserts `rows` into the `Metric` table, as one insert
    /// (`MetricService.insertJsonRows`).
    async fn insert_rows(&self, rows: &[Value]) -> Result<(), MetricWriteError>;

    /// Lists `metrics` in the project's metric catalog, each with its
    /// description and unit (`TelemetryUtil.indexMetricNameServiceNameMap`):
    /// what fails is logged, never returned.
    async fn index_metrics(&self, project_id: Uuid, metrics: &[MetricDefinition]);
}

/// Writes one project's `rows`, `rows_per_insert` to an insert, then lists
/// `metrics` in its catalog, as Node's checks' `writeMetricRows` do. Nothing
/// is written for no rows; an insert that fails stops the write.
pub async fn write_metric_rows(
    writer: &dyn MetricRowsWriter,
    project_id: Uuid,
    rows: &[Value],
    metrics: &[MetricDefinition],
    rows_per_insert: usize,
) -> Result<(), MetricWriteError> {
    if rows.is_empty() {
        return Ok(());
    }
    for chunk in rows.chunks(rows_per_insert.max(1)) {
        writer.insert_rows(chunk).await?;
    }
    writer.index_metrics(project_id, metrics).await;
    Ok(())
}

/// The project's metric catalog, where the metric names a check writes are listed.
#[derive(Clone)]
pub struct MetricCatalog {
    /// The primary database.
    pub pool: PgPool,
    /// The records' service, through which a new metric type is made.
    pub service: Arc<PgService>,
    /// Valkey, which fences the catalog's steady state off PostgreSQL.
    pub valkey: Option<Arc<ValkeyCacheBackend>>,
}

impl fmt::Debug for MetricCatalog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MetricCatalog")
            .field("has_valkey", &self.valkey.is_some())
            .finish_non_exhaustive()
    }
}

/// The `Metric` table in ClickHouse, with the project's metric catalog when one is given.
#[derive(Debug, Clone)]
pub struct ClickHouseMetricRowsWriter {
    clickhouse: ClickHouseClient,
    catalog: Option<MetricCatalog>,
}

impl ClickHouseMetricRowsWriter {
    /// Rows to `clickhouse`, metric names to `catalog`.
    pub fn new(clickhouse: ClickHouseClient, catalog: Option<MetricCatalog>) -> Self {
        Self {
            clickhouse,
            catalog,
        }
    }
}

#[async_trait]
impl MetricRowsWriter for ClickHouseMetricRowsWriter {
    async fn insert_rows(&self, rows: &[Value]) -> Result<(), MetricWriteError> {
        if rows.is_empty() {
            return Ok(());
        }
        let mut buf = Vec::with_capacity(rows.len() * 192);
        for row in rows {
            let line = serde_json::to_vec(row).map_err(|e| MetricWriteError(e.to_string()))?;
            buf.extend_from_slice(&line);
            buf.push(b'\n');
        }
        self.clickhouse
            .insert_json_each_row_bytes("MetricItemV3", &buf)
            .await
            .map_err(|e| MetricWriteError(e.to_string()))
    }

    async fn index_metrics(&self, project_id: Uuid, metrics: &[MetricDefinition]) {
        let Some(catalog) = &self.catalog else {
            return;
        };
        let entries: Vec<MetricTypeEntry> = metrics
            .iter()
            .map(|metric| MetricTypeEntry {
                name: metric.name.to_string(),
                description: Some(metric.description.to_string()),
                unit: Some(metric.unit.to_string()),
                ..MetricTypeEntry::default()
            })
            .collect();
        index_metric_name_service_name_map(
            &catalog.pool,
            &catalog.service,
            catalog.valkey.as_deref(),
            &project_id.to_string(),
            &entries,
        )
        .await;
    }
}

/// Rows kept by project, in the order each project was first seen, as Node's
/// checks keep them in a `Map`.
#[derive(Debug, Default)]
pub struct RowsByProject {
    projects: Vec<(Uuid, Vec<Value>)>,
    index: HashMap<Uuid, usize>,
}

impl RowsByProject {
    /// Adds `rows` to `project_id`'s.
    pub fn add(&mut self, project_id: Uuid, rows: Vec<Value>) {
        match self.index.get(&project_id) {
            Some(&at) => self.projects[at].1.extend(rows),
            None => {
                self.index.insert(project_id, self.projects.len());
                self.projects.push((project_id, rows));
            }
        }
    }

    /// Each project's rows, in the order the projects were first seen.
    pub fn into_projects(self) -> Vec<(Uuid, Vec<Value>)> {
        self.projects
    }
}
