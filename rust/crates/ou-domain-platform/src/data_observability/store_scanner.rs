//! Data Observability's scheduled store jobs: collecting due stores' tables and checks
//! ([`super::collection`]), counting watched tables ([`super::watched_tables`]), and syncing BI
//! tools ([`super::bi::sync`]).
//!
//! Cloud posture reads, telemetry scanning, and store content sampling run in Data Security's
//! jobs (`crate::data_security`).

use crate::data_observability::bi::job_bi_transport;
use crate::data_observability::bi::sync::{sync_all_bi_connections, BiReads};
use crate::data_observability::collection::{
    claim_and_queue_due_stores, collect_store, CollectionContext, EgressDatabaseHostGuard,
};
use crate::data_observability::metric_rows::{ClickHouseMetricRowsWriter, MetricCatalog};
use crate::data_observability::table_health_ingest::WatchedTableRoom;
use crate::data_observability::watched_tables::{
    self, project_ids_to_count, WatchedTableBilling, WatchedTableRoomOf,
};
use async_trait::async_trait;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_runtime::job_failures::one_failed;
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

/// What the daily count of the watched tables did (`DataObservability:CountWatchedTables`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WatchedTableCount {
    /// The projects visited.
    pub projects: u64,
    /// The projects whose count was written down.
    pub written: u64,
    /// The projects whose tables are charged, whose report this server cannot make.
    pub not_reported: u64,
}

/// What tells the payment provider of a project's watched tables (`WatchedTableMeteredPlan
/// .reportCost`): the Enterprise Edition's billing, which holds the provider and reads whether
/// the project may be charged.
#[async_trait]
pub trait WatchedTableCostReport: Send + Sync + std::fmt::Debug {
    /// Tells the provider the month's cost of `count` watched tables of `project_id`, whose last
    /// report that went through counted `reported`. An error leaves the count as it was.
    async fn report(&self, project_id: Uuid, count: i64, reported: i64) -> Result<(), String>;
}

/// `DataObservability:CountWatchedTables` (Node's daily cron and
/// `WatchedTableMeteredPlan.reportQuantityToBillingProvider`): with billing on, each project with
/// a watched table, and each whose last report had some, is counted. The count is kept on the
/// project (`currentWatchedTablesCount`) once the report went through - a project with none now
/// and none then has nothing to report. Where the install named the watched tables' price the
/// count is a cost the payment provider is told of, through `report`; without one - a server
/// whose billing has no provider - such a project's count is left as it was, so it is visited,
/// and its report tried, again. A project that could not be counted, or whose report failed, is
/// logged and the others are counted.
pub async fn count_watched_tables(
    pool: &PgPool,
    billing: &WatchedTableBilling,
    report: Option<&dyn WatchedTableCostReport>,
    has_passed: &(dyn Fn() -> bool + Send + Sync),
) -> Result<WatchedTableCount, String> {
    let mut done = WatchedTableCount::default();
    if !billing.billing_enabled {
        return Ok(done);
    }
    let projects = project_ids_to_count(pool).await.map_err(|err| {
        format!("Failed to read the projects whose watched tables are counted: {err}")
    })?;
    for project_id in projects {
        if has_passed() {
            tracing::warn!("Data Observability: the daily watched tables count ran out of time before every project was counted.");
            break;
        }
        done.projects += 1;
        match count_project(pool, billing, report, project_id).await {
            Ok(Counted::Written) => done.written += 1,
            Ok(Counted::NotReported) => done.not_reported += 1,
            Ok(Counted::Unchanged) => {}
            Err(error) => {
                tracing::error!(
                "Data Observability: could not count the watched tables of project {project_id}: {error}"
            );
                one_failed("projects", &error);
            }
        }
    }
    Ok(done)
}

/// What counting one project did.
enum Counted {
    Written,
    NotReported,
    Unchanged,
}

async fn count_project(
    pool: &PgPool,
    billing: &WatchedTableBilling,
    report: Option<&dyn WatchedTableCostReport>,
    project_id: Uuid,
) -> Result<Counted, String> {
    let count = watched_tables::count_watched_tables(pool, project_id)
        .await
        .map_err(|error| error.to_string())?;
    let reported: Option<Option<i32>> = sqlx::query_scalar(
        r#"SELECT "currentWatchedTablesCount" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| error.to_string())?;
    let Some(reported) = reported else {
        return Ok(Counted::Unchanged);
    };
    // No tables now, and none then: nothing to write, nothing to tell.
    if count == 0 && reported.unwrap_or(0) == 0 {
        return Ok(Counted::Unchanged);
    }
    if billing.has_price {
        let Some(report) = report else {
            return Ok(Counted::NotReported);
        };
        // Kept once the report went through; a failed one leaves the count as it was.
        report
            .report(project_id, count, i64::from(reported.unwrap_or(0)))
            .await?;
    }
    if reported.map(i64::from) == Some(count) {
        return Ok(Counted::Unchanged);
    }
    sqlx::query(
        r#"UPDATE "Project" SET "currentWatchedTablesCount" = $2 WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(i32::try_from(count).unwrap_or(i32::MAX))
    .execute(pool)
    .await
    .map_err(|error| error.to_string())?;
    Ok(Counted::Written)
}

fn extract_uuid_payload(ctx: &WorkerJobContext, key: &str) -> Option<Uuid> {
    let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
    data.get(key)
        .or_else(|| ctx.payload.get(key))
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
}

/// Why a collection cannot be recorded without ClickHouse.
pub(crate) const NO_TELEMETRY_DATABASE: &str = "Data Observability cannot collect a store: the telemetry database is not reachable from this process.";

/// What writes a collection's metric rows, and lists their names in the project's catalog; none
/// where the process reaches no ClickHouse.
pub(crate) fn metric_rows_writer(deps: &ExecutorDeps) -> Option<ClickHouseMetricRowsWriter> {
    let catalog = MetricCatalog {
        pool: deps.pool.clone(),
        service: Arc::clone(&deps.service),
        valkey: deps.valkey.clone(),
    };
    Some(ClickHouseMetricRowsWriter::new(
        deps.clickhouse.clone()?,
        Some(catalog),
    ))
}

/// The collection of one store, with what the executor's deps reach: ClickHouse for its
/// metric rows, the egress guard the server keeps, the key its connection string is kept with.
/// A bucket is read through `clouds`.
pub async fn collect_store_with_deps(
    deps: &ExecutorDeps,
    clouds: Option<&Clouds>,
    watched_tables: &dyn WatchedTableRoom,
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
    let Some(writer) = metric_rows_writer(deps) else {
        return Err(NO_TELEMETRY_DATABASE.to_string());
    };
    let guard = server_database_host_guard(deps);
    let previous_secret = deps.env.previous_encryption_secret();
    let ctx = CollectionContext {
        pool: &deps.pool,
        service: &deps.service,
        cache: deps.cache.as_ref(),
        writer: &writer,
        watched_tables,
        guard: &guard,
        encryption_secret: deps.service.encryption_secret(),
        previous_encryption_secret: previous_secret.as_deref(),
        transport: Some(job_bi_transport(deps)),
        clouds,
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
    /// What signs in to the customers' clouds, and keeps their sessions from job to job.
    clouds: Option<Arc<Clouds>>,
    /// What the install charges for watched tables.
    watched_tables: WatchedTableBilling,
    /// What tells the payment provider of their cost, where a server's billing has one.
    cost_report: Option<Arc<dyn WatchedTableCostReport>>,
}

impl DataStoreScannerExecutor {
    /// Creates a new Data Security / Data Observability store executor, on a server that charges
    /// nothing for watched tables.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self::with_watched_table_billing(deps, WatchedTableBilling::default())
    }

    /// The same, charging for watched tables as `watched_tables` says (`WatchedTableLimit`).
    pub fn with_watched_table_billing(
        deps: ExecutorDeps,
        watched_tables: WatchedTableBilling,
    ) -> Self {
        let clouds = Clouds::new(Arc::clone(&deps.env), Some(Arc::clone(&deps.cache)))
            .ok()
            .map(Arc::new);
        Self {
            deps,
            clouds,
            watched_tables,
            cost_report: None,
        }
    }

    /// The same, telling the payment provider of the watched tables' cost through `report`.
    pub fn with_cost_report(mut self, report: Arc<dyn WatchedTableCostReport>) -> Self {
        self.cost_report = Some(report);
        self
    }
}

/// The jobs whose work depends on what the install charges for watched tables: a collection,
/// which adds no table past a project's free ones where it has no way to pay, and the daily
/// count.
pub const WATCHED_TABLE_JOBS: [&str; 2] = [
    "DataObservability:CollectStore",
    "DataObservability:CountWatchedTables",
];

/// Runs [`WATCHED_TABLE_JOBS`] charging for watched tables as `watched_tables` says: what a
/// server composes once it knows how a project's way to pay is read.
pub fn register_watched_table_jobs(
    registry: &mut ou_workers::catalog::DomainExecutorRegistry,
    deps: &ExecutorDeps,
    watched_tables: WatchedTableBilling,
) {
    let executor: Arc<dyn DomainJobExecutor> = Arc::new(
        DataStoreScannerExecutor::with_watched_table_billing(deps.clone(), watched_tables),
    );
    for job_name in WATCHED_TABLE_JOBS {
        registry.register_job(job_name, Arc::clone(&executor));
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
                let room = WatchedTableRoomOf {
                    pool: self.deps.pool.clone(),
                    billing: self.watched_tables.clone(),
                };
                let clouds = self.clouds.as_deref();
                let collected =
                    collect_store_with_deps(&self.deps, clouds, &room, project_id, store_id)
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
                let deadline = ctx.deadline.clone();
                let has_passed = move || deadline.has_passed();
                let count = count_watched_tables(
                    &self.deps.pool,
                    &self.watched_tables,
                    self.cost_report.as_deref(),
                    &has_passed,
                )
                .await
                .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: count.projects,
                    summary: if self.watched_tables.billing_enabled {
                        format!(
                            "Counted the watched tables of {} projects: {} counts written, {} whose cost this server reports to no payment provider",
                            count.projects, count.written, count.not_reported
                        )
                    } else {
                        "Billing is off: watched tables are not counted for the bill".to_string()
                    },
                })
            }
            // Every enabled BI tool's dashboards, a few tools at a time (`DataBiSync.syncAll`).
            "DataObservability:SyncBiDashboards" => {
                let transport = job_bi_transport(&self.deps);
                let reads = BiReads {
                    service: &self.deps.service,
                    pool: &self.deps.pool,
                    transport: transport.as_ref(),
                    trial_gate: self.deps.trial_gate.as_ref(),
                };
                let count = sync_all_bi_connections(reads, chrono::Utc::now(), &ctx.deadline)
                    .await
                    .map_err(|e| HandlerError::Failed(e.to_string()))?;
                Ok(JobExecutionResult {
                    records_processed: u64::try_from(count).unwrap_or(0),
                    summary: format!("Read {count} BI tools"),
                })
            }
            other => Err(HandlerError::Failed(format!(
                "DataStoreScannerExecutor does not handle `{other}`"
            ))),
        }
    }
}
