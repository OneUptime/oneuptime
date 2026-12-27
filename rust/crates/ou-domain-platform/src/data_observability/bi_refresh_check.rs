//! `DataObservability:CheckBiRefreshes` (Node's `DataBiRefreshCheck`), every
//! five minutes: every Power BI dataset whose refresh failed.
//!
//! Power BI is read once an hour, and a refresh read an hour late would fall
//! outside a monitor's window. So the hourly read only keeps the datasets
//! failing ([`bi_refresh`](crate::data_observability::bi_refresh)), and every
//! five minutes each one kept writes `oneuptime.data.bi.refresh_failed` from
//! what was kept, stamped now: 1 while it fails, 0 for the hour after a later
//! refresh completed. Nothing is asked of Power BI here. A tool turned off is
//! not read, and writes nothing.
//!
//! The tools are read 500 at a time, oldest first; a tool whose rows cannot
//! be written is logged and the rest go on.

use crate::data_observability::bi_refresh::{
    data_bi_refresh_failed_value, read_data_bi_failed_refreshes, DataBiFailedRefresh,
};
use crate::data_observability::metric_rows::{
    build_metric_row, write_metric_rows, MetricDefinition, MetricRowsWriter, MetricValue,
};
use crate::data_observability::CheckError;
use chrono::{DateTime, Utc};
use ou_db_pg::monitor_metric_retention::MonitorMetricRetention;
use ou_runtime::job_failures::one_failed;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use uuid::Uuid;

/// The job this runs.
pub const CHECK_BI_REFRESHES: &str = "DataObservability:CheckBiRefreshes";

/// The BI tools read at a time (`CONNECTIONS_PER_PAGE`).
pub const CONNECTIONS_PER_PAGE: i64 = 500;

/// The BI tool whose failed refreshes are kept (`DataBiTool.PowerBI`).
pub const POWER_BI: &str = "Power BI";

/// 1 while a dataset's refresh fails (`DataBiMetricName.RefreshFailed`).
pub const REFRESH_FAILED_METRIC: &str = "oneuptime.data.bi.refresh_failed";

/// The attribute naming the BI tool (`DataBiAttribute.ConnectionId`).
pub const CONNECTION_ID_ATTRIBUTE: &str = "oneuptime.data.bi.connection.id";
/// The attribute with the BI tool's name (`DataBiAttribute.ConnectionName`).
pub const CONNECTION_NAME_ATTRIBUTE: &str = "oneuptime.data.bi.connection.name";
/// The attribute naming the dataset (`DataBiAttribute.DatasetId`).
pub const DATASET_ID_ATTRIBUTE: &str = "oneuptime.data.bi.dataset.id";
/// The attribute with the dataset's name (`DataBiAttribute.DatasetName`).
pub const DATASET_NAME_ATTRIBUTE: &str = "oneuptime.data.bi.dataset.name";
/// The attribute with the dataset's workspace (`DataBiAttribute.Workspace`).
pub const WORKSPACE_ATTRIBUTE: &str = "oneuptime.data.bi.workspace.name";

/// The record kind of a BI tool's rows (`ServiceType.DataBiConnection`).
pub const DATA_BI_CONNECTION_ENTITY_TYPE: &str = "DataBiConnection";

/// The metrics a BI tool writes (`DATA_BI_METRICS`).
pub const DATA_BI_METRICS: [MetricDefinition; 1] = [MetricDefinition {
    name: REFRESH_FAILED_METRIC,
    description: "1 while a Power BI dataset's last refresh failed or was cancelled, 0 for the hour after a later refresh completed.",
    unit: "",
}];

/// A BI tool as the check reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct BiConnectionRow {
    /// The BI tool.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// Its name.
    pub name: String,
    /// The datasets it keeps as failing (`failedRefreshes`).
    pub failed_refreshes: Option<Value>,
}

/// A dataset's metric row (`buildBiRefreshMetricRow`).
pub fn bi_refresh_metric_row(
    connection: &BiConnectionRow,
    refresh: &DataBiFailedRefresh,
    value: f64,
    at: DateTime<Utc>,
    retention_days: i64,
) -> Value {
    build_metric_row(&MetricValue {
        project_id: connection.project_id,
        entity_id: connection.id,
        entity_type: DATA_BI_CONNECTION_ENTITY_TYPE,
        metric_name: REFRESH_FAILED_METRIC,
        attributes: BTreeMap::from([
            (
                CONNECTION_ID_ATTRIBUTE.to_string(),
                connection.id.to_string(),
            ),
            (
                CONNECTION_NAME_ATTRIBUTE.to_string(),
                connection.name.clone(),
            ),
            (DATASET_ID_ATTRIBUTE.to_string(), refresh.dataset_id.clone()),
            (
                DATASET_NAME_ATTRIBUTE.to_string(),
                refresh.dataset_name.clone(),
            ),
            (
                WORKSPACE_ATTRIBUTE.to_string(),
                refresh.workspace.clone().unwrap_or_default(),
            ),
        ]),
        value,
        at,
        retention_days,
    })
}

/// The rows one tool writes now: one per dataset kept, while it still writes
/// (`getBiRefreshMetricRows`).
pub fn bi_refresh_metric_rows(
    connection: &BiConnectionRow,
    now: DateTime<Utc>,
    retention_days: i64,
) -> Vec<Value> {
    read_data_bi_failed_refreshes(connection.failed_refreshes.as_ref())
        .iter()
        .filter_map(|refresh| {
            data_bi_refresh_failed_value(refresh, now)
                .map(|value| bi_refresh_metric_row(connection, refresh, value, now, retention_days))
        })
        .collect()
}

/// The next [`CONNECTIONS_PER_PAGE`] Power BI tools turned on that keep failed refreshes, after
/// the one with the id `after`.
pub async fn find_connections_page(
    pool: &PgPool,
    after: Option<Uuid>,
) -> Result<Vec<BiConnectionRow>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "failedRefreshes"
           FROM "DataBiConnection"
           WHERE "tool" = $1 AND "isEnabled" = true AND "failedRefreshes" IS NOT NULL
             AND "deletedAt" IS NULL AND ($3::uuid IS NULL OR "_id" > $3)
           ORDER BY "_id"
           LIMIT $2"#,
    )
    .bind(POWER_BI)
    .bind(CONNECTIONS_PER_PAGE)
    .bind(after)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(BiConnectionRow {
                id: row.try_get("_id")?,
                project_id: row.try_get("projectId")?,
                name: row.try_get("name")?,
                failed_refreshes: row.try_get("failedRefreshes")?,
            })
        })
        .collect()
}

/// Every Power BI dataset kept as failing (`DataBiRefreshCheck.checkAll`),
/// each tool's rows written in one insert. Returns how many rows were written.
pub async fn check_all_bi_refreshes(
    pool: &PgPool,
    writer: &dyn MetricRowsWriter,
    retention: &MonitorMetricRetention,
    now: DateTime<Utc>,
) -> Result<u64, CheckError> {
    let retention_days = retention.retention_days(pool, Utc::now()).await;
    let mut written = 0;
    let mut after = None;
    loop {
        let connections = find_connections_page(pool, after).await?;
        for connection in &connections {
            let rows = bi_refresh_metric_rows(connection, now, retention_days);
            if rows.is_empty() {
                continue;
            }
            match write_metric_rows(
                writer,
                connection.project_id,
                &rows,
                &DATA_BI_METRICS,
                usize::MAX,
            )
            .await
            {
                Ok(()) => written += rows.len() as u64,
                Err(error) => {
                    tracing::error!(
                        "Data Observability: could not write the failed refreshes of BI tool {}",
                        connection.id
                    );
                    tracing::error!("{error}");
                    one_failed("BI tools", &error);
                }
            }
        }
        if (connections.len() as i64) < CONNECTIONS_PER_PAGE {
            break;
        }
        after = connections.last().map(|connection| connection.id);
    }
    Ok(written)
}
