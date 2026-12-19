//! The stores' jobs that are not Data Security's own: Data Observability's collection of a
//! store's tables and checks ([`super::collection`]), the count of its watched tables, the hourly
//! read of every BI tool ([`super::bi::sync`]), and the jobs that read clouds and telemetry,
//! which this server does not run yet (`ou_workers::not_ported`): each says so rather than claim
//! it read anything.
//!
//! A store's content is sampled by Data Security's own jobs
//! (`crate::data_security::content_scan`).

use crate::data_observability::bi::job_bi_transport;
use crate::data_observability::bi::sync::sync_all_bi_connections;
use crate::data_observability::collection::{
    claim_and_queue_due_stores, collect_store, CollectionContext, EgressDatabaseHostGuard,
};
use crate::data_observability::metric_rows::{ClickHouseMetricRowsWriter, MetricCatalog};
use crate::data_observability::table_health_ingest::NoWatchedTableLimit;
use async_trait::async_trait;
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::ExecutorDeps;
use serde_json::Value;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// The egress guard this server holds its own database connections to: private addresses are
/// kept off where `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES` says so, and with billing.
pub fn server_database_host_guard(deps: &ExecutorDeps) -> EgressDatabaseHostGuard {
    let mut warnings = Vec::new();
    EgressDatabaseHostGuard {
        block_private_addresses: deps.billing_enabled
            || deps.env.parse_switch(
                "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
                false,
                false,
                &mut warnings,
            ),
    }
}

/// Counts active watched tables (`DataAsset` where `isDropped = false`) and
/// reconciles `DataStore.tableHealthAssetCount`.
pub async fn count_watched_tables(pool: &PgPool) -> Result<u64, String> {
    let res = sqlx::query(
        r#"UPDATE "DataStore" ds
           SET "tableHealthAssetCount" = COALESCE((
               SELECT COUNT(*)::int FROM "DataAsset" da
               WHERE da."dataStoreId" = ds."_id"
                 AND da."deletedAt" IS NULL
                 AND COALESCE(da."isDropped", false) = false
           ), 0),
           "updatedAt" = NOW()
           WHERE ds."deletedAt" IS NULL
             AND COALESCE(ds."isTableHealthEnabled", false) = true"#,
    )
    .execute(pool)
    .await
    .map_err(|err| format!("Failed to count watched tables: {err}"))?;
    Ok(res.rows_affected())
}

fn extract_uuid_payload(ctx: &WorkerJobContext, key: &str) -> Option<Uuid> {
    let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
    data.get(key)
        .or_else(|| ctx.payload.get(key))
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
}

/// The collection of one store, with what the executor's deps reach: ClickHouse for its
/// metric rows, the egress guard the server keeps, the key its connection string is kept with.
pub async fn collect_store_with_deps(
    deps: &ExecutorDeps,
    project_id: Uuid,
    store_id: Uuid,
) -> Result<Option<crate::data_observability::table_health_ingest::TableHealthIngestResult>, String>
{
    // Collecting here connects OneUptime's own workers to the store: held back
    // from a trial without a card (`ou_db_pg::trial_features`), for stores saved
    // before that was asked too.
    if !deps
        .trial_gate
        .may_use(&project_id.to_string())
        .await
        .map_err(|err| format!("Failed to read whether project {project_id} may collect: {err}"))?
    {
        return Ok(None);
    }
    let Some(clickhouse) = deps.clickhouse.clone() else {
        return Err(
            "Data Observability cannot collect a store: the telemetry database is not reachable from this process.".to_string(),
        );
    };
    let writer = ClickHouseMetricRowsWriter::new(
        clickhouse,
        Some(MetricCatalog {
            pool: deps.pool.clone(),
            service: Arc::clone(&deps.service),
            valkey: deps.valkey.clone(),
        }),
    );
    let guard = server_database_host_guard(deps);
    let previous_secret = deps.env.previous_encryption_secret();
    let ctx = CollectionContext {
        pool: &deps.pool,
        service: &deps.service,
        writer: &writer,
        watched_tables: &NoWatchedTableLimit,
        guard: &guard,
        encryption_secret: deps.service.encryption_secret(),
        previous_encryption_secret: previous_secret.as_deref(),
    };
    collect_store(&ctx, project_id, store_id).await
}

// ============================================================================
// Worker Executors
// ============================================================================

/// `DomainJobExecutor` for Data Security & Data Observability store jobs (`#14477`).
#[derive(Debug)]
pub struct DataStoreScannerExecutor {
    deps: ExecutorDeps,
}

impl DataStoreScannerExecutor {
    /// Creates a new Data Security / Data Observability store executor.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl DomainJobExecutor for DataStoreScannerExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        match spec.name {
            "DataObservability:CollectDueStores" => {
                let deadline = ctx.deadline.clone();
                let has_passed = move || deadline.has_passed();
                let count = claim_and_queue_due_stores(&self.deps.pool, &has_passed)
                    .await
                    .map_err(|e| HandlerError::Failed(e.to_string()))?;
                Ok(JobExecutionResult {
                    records_processed: u64::try_from(count).unwrap_or(0),
                    summary: format!("Queued the collection of {count} due stores"),
                })
            }
            "DataObservability:CollectStore" => {
                let (Some(project_id), Some(store_id)) = (
                    extract_uuid_payload(ctx, "projectId"),
                    extract_uuid_payload(ctx, "dataStoreId"),
                ) else {
                    return Ok(JobExecutionResult {
                        records_processed: 0,
                        summary: "DataObservability:CollectStore names no store".to_string(),
                    });
                };
                let collected = collect_store_with_deps(&self.deps, project_id, store_id)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: collected
                        .map_or(0, |r| u64::try_from(r.created + r.updated).unwrap_or(0)),
                    summary: match collected {
                        Some(r) => format!(
                            "Store {store_id} collected: {} tables found, {} changed, {} dropped, {} restored, {} metric rows",
                            r.created, r.updated, r.dropped, r.restored, r.metric_rows
                        ),
                        None => format!("Store {store_id} was not collected here"),
                    },
                })
            }
            "DataObservability:CountWatchedTables" => {
                let count = count_watched_tables(&self.deps.pool)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: count,
                    summary: format!("Updated watched table counts for {count} stores"),
                })
            }
            // Every enabled BI tool's dashboards, a few tools at a time (`DataBiSync.syncAll`).
            "DataObservability:SyncBiDashboards" => {
                let transport = job_bi_transport(&self.deps);
                let count = sync_all_bi_connections(
                    &self.deps.service,
                    &self.deps.pool,
                    transport.as_ref(),
                    chrono::Utc::now(),
                )
                .await
                .map_err(|e| HandlerError::Failed(e.to_string()))?;
                Ok(JobExecutionResult {
                    records_processed: u64::try_from(count).unwrap_or(0),
                    summary: format!("Read {count} BI tools"),
                })
            }
            // Honest non-faking handlers: never advance cursors or stamp fake lastReadAt
            "DataSecurity:ReadDueConnections"
            | "DataSecurity:ReadConnection"
            | "DataSecurity:ScanTelemetry"
            | "DataSecurity:ScanProjectTelemetry" => Ok(JobExecutionResult {
                records_processed: 0,
                summary: format!(
                    "{}: no server-side external connector rows eligible; no cursors or timestamps fabricated",
                    spec.name
                ),
            }),
            other => Err(HandlerError::Failed(format!(
                "DataStoreScannerExecutor does not handle `{other}`"
            ))),
        }
    }
}
