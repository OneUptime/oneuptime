//! The table of costs: what it holds of a report's windows, and the writing of its rows.

use super::corrections::{corrected, StoredCosts};
use super::rows::{CostRow, Report, COSTS};
use super::CostIngestError;
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_db_ch::{
    ChParamType, ClickHouseClient, ClickHouseInsertSettings, ParamOptions, QuerySettings,
    Statement, TimeoutOverflowMode,
};
use serde::Deserialize;
use std::collections::BTreeSet;
use std::future::Future;
use std::time::Duration;

pub(super) const COST_TABLE: &str = "KubernetesCostAllocationV1";

const LOCK_NAMESPACE: &str = "kubernetes-cost-ingest";
/// How long a server that stopped keeps the others from a cluster's costs.
const LOCK_LASTS: Duration = Duration::from_secs(60);
/// How long a report waits for another of its cluster: less than its agent waits for it.
const LOCK_WAIT: Duration = Duration::from_secs(20);

/// The table of costs in ClickHouse, and the locks that let one report of a cluster at a time look
/// at it and write to it.
#[derive(Debug, Clone)]
pub struct KubernetesCostTable {
    clickhouse: ClickHouseClient,
    locks: Semaphore,
}

/// A window that holds rows, by when it begins.
#[derive(Deserialize)]
struct HeldWindow {
    begins: String,
}

impl KubernetesCostTable {
    /// The table `clickhouse` holds, whose clusters are locked through `locks`. What it holds is
    /// read where it is written, not from a copy that may be behind.
    pub fn new(clickhouse: &ClickHouseClient, locks: Semaphore) -> Self {
        Self {
            clickhouse: clickhouse.reading_from_primary(),
            locks,
        }
    }

    /// Stores those of `rows` that are not stored yet: of a first reading the windows no other
    /// delivery stored, of a later one what it changes. The rows it stored.
    pub(super) async fn store(
        &self,
        report: &Report,
        rows: Vec<CostRow>,
    ) -> Result<Vec<CostRow>, CostIngestError> {
        if rows.is_empty() {
            return Ok(rows);
        }
        self.locked(report, async {
            let begins: BTreeSet<String> = rows.iter().map(|row| row.window_text().0).collect();
            let begins: Vec<String> = begins.into_iter().collect();
            let rows = if report.is_correction {
                corrected(report, rows, self.held_costs(report, &begins).await?)
            } else {
                let held = self.held_windows(report, &begins).await?;
                rows.into_iter()
                    .filter(|row| !held.contains(&row.window_text().0))
                    .collect()
            };
            self.insert(report, &rows).await?;
            Ok(rows)
        })
        .await
    }

    async fn locked<T>(
        &self,
        report: &Report,
        work: impl Future<Output = Result<T, CostIngestError>>,
    ) -> Result<T, CostIngestError> {
        let cluster = format!("{}-{}", report.project_id, report.cluster.id);
        let lock = self
            .locks
            .lock(LockRequest {
                lock_timeout: Some(LOCK_LASTS),
                acquire_timeout: Some(LOCK_WAIT),
                ..LockRequest::new(LOCK_NAMESPACE, cluster)
            })
            .await?;
        let done = work.await;
        if let Err(error) = self.locks.release(&lock).await {
            tracing::warn!(%error, "the lock of a cluster's costs was not given back");
        }
        done
    }

    /// Which of the windows that begin at `begins` a first reading leaves alone: those with rows
    /// of another delivery, and those that hold this part of this one. An older agent does not
    /// say which delivery it is: any row counts.
    async fn held_windows(
        &self,
        report: &Report,
        begins: &[String],
    ) -> Result<BTreeSet<String>, CostIngestError> {
        let mut statement =
            Statement::from_sql("SELECT toString(toDateTime(windowStart)) AS begins");
        push_rows_of(&mut statement, report, begins);
        if !report.shipment_id.is_empty() {
            statement.push_sql(" AND (shipmentId != ");
            statement.push_text_param(&report.shipment_id, ParamOptions::plain());
            statement.push_sql(" OR shipmentChunk = ");
            statement.push_param(ChParamType::Int32, report.shipment_chunk.to_string());
            statement.push_sql(")");
        }
        statement.push_sql(" GROUP BY begins");
        let held: Vec<HeldWindow> = self
            .clickhouse
            .query_statement_rows(&statement, &read_settings())
            .await?;
        Ok(held.into_iter().map(|window| window.begins).collect())
    }

    /// What the windows that begin at `begins` hold of each container
    /// (`KubernetesCostAllocationService.findWindowSlices`).
    async fn held_costs(
        &self,
        report: &Report,
        begins: &[String],
    ) -> Result<Vec<StoredCosts>, CostIngestError> {
        let sums = COSTS.map(|column| format!("sum({column})")).join(", ");
        let mut statement = Statement::from_sql(format!(
            "SELECT [toString(toDateTime(windowStart)), toString(toDateTime(windowEnd))] AS itsWindow, [namespace, toString(controllerKind), controllerName, podName, containerName] AS names, any(nodeName) AS node, any(providerId) AS provider, any(labels) AS itsLabels, anyIf(costEngine, NOT isCostAdjustment) AS pricedBy, anyIf(costEngineService, NOT isCostAdjustment) AS pricedByService, [{sums}] AS costs"
        ));
        push_rows_of(&mut statement, report, begins);
        statement.push_sql(" GROUP BY windowStart, windowEnd, namespace, controllerKind, controllerName, podName, containerName");
        Ok(self
            .clickhouse
            .query_statement_rows(&statement, &read_settings())
            .await?)
    }

    /// One insert, answered once its rows are in the table of their shard: the cluster's next
    /// report finds them, all of them or none.
    async fn insert(&self, report: &Report, rows: &[CostRow]) -> Result<(), CostIngestError> {
        if rows.is_empty() {
            return Ok(());
        }
        let mut lines = String::new();
        for row in rows {
            lines.push_str(&report.line(row).to_string());
            lines.push('\n');
        }
        let mut settings = ClickHouseInsertSettings {
            wait_for_async_insert: true,
            ..self.clickhouse.insert_settings().clone()
        };
        settings
            .additional_settings
            .insert("distributed_foreground_insert".to_string(), "1".to_string());
        self.clickhouse
            .insert_json_each_row_bytes_with_settings(COST_TABLE, lines.as_bytes(), &settings)
            .await?;
        Ok(())
    }
}

/// ` FROM` the report's cluster's rows of the windows that begin at `begins`.
fn push_rows_of(statement: &mut Statement, report: &Report, begins: &[String]) {
    statement.push_sql(&format!(" FROM {COST_TABLE} WHERE projectId = "));
    statement.push_text_param(&report.project_id, ParamOptions::plain());
    statement.push_sql(" AND kubernetesClusterId = ");
    statement.push_text_param(&report.cluster.id, ParamOptions::plain());
    statement.push_sql(" AND windowStart IN (SELECT toDateTime64(arrayJoin(");
    statement.push_text_array_param(begins, ParamOptions::plain());
    statement.push_sql("), 9))");
}

fn read_settings() -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(60),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    }
}
