//! What a Kubernetes cluster costs, as its cost agent reports it (`POST /kubernetes-cost/ingest`,
//! Node's `KubernetesCostIngestService`): a row for each container and window, priced by the
//! cluster's cost engine, and the four `oneuptime.kubernetes.cost.*` metrics of those rows.
//!
//! An agent sends a window again after a restart or a timeout, and two replicas send it twice. A
//! window counts once, as the first shipment of it said. A later reading of a window
//! (`correction`) stores what it changes. A report looks at the table and writes to it under its
//! cluster's lock, so that two of them never both find a window empty.

mod cluster;
mod corrections;
mod metrics;
mod rows;
mod table;

pub use cluster::{
    find_or_create_cluster, kubernetes_cost_retention, CostCluster, KubernetesCostRetention,
};
pub use table::KubernetesCostTable;

use crate::auth::TelemetryState;
use crate::wire::{write_ch_rows, write_own_rows};
use chrono::Utc;
use ou_cache::redis_semaphore::SemaphoreError;
use ou_db_ch::ClickHouseError;
use ou_telemetry::auth::BudgetSignal;
use ou_telemetry::inventory::heartbeat::{write_liveness, KUBERNETES_CLUSTER};
use ou_telemetry::kept_times::{is_time_kept, say_left_out};
use ou_telemetry::otlp_http::{ProjectPipelineConfig, SettingsUnreadableError};
use ou_telemetry::past_days::{open_past_days, TooManyPastDays};
use rows::{CostRow, Report};
use serde_json::{Map, Value};
use table::COST_TABLE;

const METRIC_TABLE: &str = "MetricItemV3";

/// Why a report was not stored. Its agent sends it again.
#[derive(Debug, thiserror::Error)]
pub(crate) enum CostIngestError {
    /// The cluster could not be found or made.
    #[error("the cluster could not be read: {0}")]
    Cluster(#[from] sqlx::Error),
    /// For how long its project keeps it could not be read.
    #[error(transparent)]
    Settings(#[from] SettingsUnreadableError),
    /// Its windows are of more days long past than its project may send for now.
    #[error(transparent)]
    TooManyPastDays(#[from] TooManyPastDays),
    /// Another report of the cluster is being stored, or nobody can say whether one is.
    #[error("the cluster's lock was not given: {0}")]
    Lock(#[from] SemaphoreError),
    /// What is stored could not be read, or the rows not written.
    #[error("the table of costs did not answer: {0}")]
    Table(#[from] ClickHouseError),
}

/// Stores the `report` of the cluster `cluster_name`, its shape checked by the route.
pub(crate) async fn store_report(
    state: &TelemetryState,
    project_id: &str,
    cluster_name: &str,
    report: &Map<String, Value>,
) -> Result<(), CostIngestError> {
    let received_at = Utc::now();
    let pool = state.pg_pool.as_ref();
    let cluster = find_or_create_cluster(pool, project_id, cluster_name).await?;
    if let Some(pool) = pool {
        write_liveness(pool, &KUBERNETES_CLUSTER, &cluster.id).await;
    }
    let project = match state.otlp_service.as_deref() {
        Some(otlp) => {
            otlp.pipeline_config
                .get_project_config(project_id, BudgetSignal::Metrics)
                .await?
        }
        None => ProjectPipelineConfig::default(),
    };
    let retention = kubernetes_cost_retention(pool, project_id, &cluster.id, &project).await?;

    let read = report.get("allocations").and_then(Value::as_array);
    // Costs are kept from their own time on, so those of a day to come would stay until then.
    let (rows, left_out): (Vec<CostRow>, Vec<CostRow>) = read
        .into_iter()
        .flatten()
        .filter_map(CostRow::read)
        .partition(|row| is_time_kept(row.window.0, received_at));
    say_left_out(project_id, "Kubernetes costs", left_out.len());
    let days = rows.iter().flat_map(|row| {
        let (begins, _) = row.window_text();
        [(COST_TABLE, begins.clone()), (METRIC_TABLE, begins)]
    });
    open_past_days(project_id, days)?;
    let report = Report::read(project_id, cluster, report, retention, received_at);
    let stored = match &state.kubernetes_costs {
        Some(table) => table.store(&report, rows).await?,
        // Nothing is known to be stored: a correction has nothing to correct.
        None if report.is_correction => Vec::new(),
        None => {
            let lines: Vec<Value> = rows.iter().map(|row| report.line(row)).collect();
            write_ch_rows(state.ingest_buffer.as_ref(), COST_TABLE, &lines).await?;
            rows
        }
    };
    write_metrics(state, &report, &stored).await;
    Ok(())
}

/// The metrics of the rows `stored`, once those are. Never fails the report: sent again, it would
/// find its rows stored and write no metric.
async fn write_metrics(state: &TelemetryState, report: &Report, stored: &[CostRow]) {
    let points = metrics::lines(report, stored);
    if points.is_empty() {
        return;
    }
    if let Err(error) = write_own_rows(state.ingest_buffer.as_ref(), METRIC_TABLE, &points).await {
        tracing::error!(%error, cluster = report.cluster.id, "the cost metrics of a cluster were not written");
        return;
    }
    if let Some(otlp) = state.otlp_service.as_deref() {
        otlp.service_resolver
            .index_metrics(&report.project_id, &metrics::catalog(&report.currency))
            .await;
    }
}
