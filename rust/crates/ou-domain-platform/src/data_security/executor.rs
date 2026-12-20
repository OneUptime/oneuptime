//! Runs Data Security's jobs (Node's `Workers/Jobs/DataSecurity/DataSecurityJobs.ts` at
//! `9d77202ce4e`).
//!
//! - Every 15 minutes, each project's stores are discovered from inventory, the Database
//!   product and the service map.
//! - Every day, every project with a store and checks on is evaluated, so accepted risks expire
//!   and stale data ages into its check on time even when nothing was scanned.
//! - A little after each evaluation, the project's issues are grouped by what made them.
//! - A store's owners' email held for OneUptime AI's analysis is sent.
//! - Every five minutes the stores whose content is due are claimed, and each is sampled by a job
//!   of its own ([`super::content_scan`]).
//!
//! While Data Security is switched off on the server its schedules queue nothing; discovery goes
//! on until Data Observability is off too, as the stores it finds are the databases and buckets
//! Data Observability suggests and watches.

use super::ai::owner_notice::{self, NoticeOutcome};
use super::content_scan::runner::{queue_due_scans, scan_store, ScanContext, ScanOutcome};
use super::discovery::discover_project;
use super::evaluator::evaluate_project;
use super::grouper::Grouper;
use super::jobs::{
    queue_discovery, queue_evaluation, queue_telemetry_scan, HeldOwnerNotice, DISCOVER_PROJECT_JOB,
    EVALUATE_PROJECT_JOB, GROUP_ISSUES_JOB, NOTIFY_OWNERS_JOB, SCAN_PROJECT_TELEMETRY_JOB,
    SCAN_STORE_JOB,
};
use super::schedules::{discovery_projects, evaluation_projects};
use super::telemetry::scanner::{scan_project_telemetry_job, telemetry_scan_projects};
use crate::data_observability::store_scanner::server_database_host_guard;
use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::server_products::{
    off_product_of_record_table, ProductKey, ServerProductsOff, ServerProductsSource,
};
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::support::ExecutorDeps;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

/// Finds each project's stores every quarter of an hour.
pub const DISCOVER_JOB: &str = "DataSecurity:Discover";
/// Evaluates every project's stores once a day.
pub const EVALUATE_ALL_JOB: &str = "DataSecurity:EvaluateAll";
/// Claims the stores whose content is due, every five minutes.
pub const SCAN_DUE_STORES_JOB: &str = "DataSecurity:ScanDueStores";
/// Queues a telemetry scan for every eligible project with recent telemetry.
pub const SCAN_TELEMETRY_JOB: &str = "DataSecurity:ScanTelemetry";

/// The jobs [`DataSecurityExecutor`] runs.
pub const JOBS: [&str; 10] = [
    DISCOVER_JOB,
    DISCOVER_PROJECT_JOB,
    EVALUATE_ALL_JOB,
    EVALUATE_PROJECT_JOB,
    GROUP_ISSUES_JOB,
    NOTIFY_OWNERS_JOB,
    SCAN_DUE_STORES_JOB,
    SCAN_PROJECT_TELEMETRY_JOB,
    SCAN_STORE_JOB,
    SCAN_TELEMETRY_JOB,
];

/// Runs [`JOBS`].
#[derive(Debug)]
pub struct DataSecurityExecutor {
    deps: ExecutorDeps,
    products: ServerProductsSource,
}

impl DataSecurityExecutor {
    /// Runs them with `deps`.
    pub fn new(deps: ExecutorDeps) -> Self {
        // The server says at its start what it refuses in its environment.
        let products = ServerProductsSource::from_env(&deps.env, &mut Vec::new());
        Self { deps, products }
    }

    async fn off(&self) -> ServerProductsOff {
        self.products.off_through(&self.deps.service).await
    }

    async fn is_data_security_off(&self) -> bool {
        self.off().await.contains_key(&ProductKey::DataSecurity)
    }

    /// Whether every product a data store serves is switched off on the server.
    async fn are_data_stores_off(&self) -> bool {
        let off = self.off().await;
        off_product_of_record_table("DataStore", |product| off.contains_key(&product)).is_some()
    }
}

fn done(records: usize, summary: String) -> JobExecutionResult {
    JobExecutionResult {
        records_processed: u64::try_from(records).unwrap_or(u64::MAX),
        summary,
    }
}

/// The id a job's payload holds under `key` (`readId`).
fn id_in(payload: &Value, key: &str) -> Option<Uuid> {
    let data = payload.get("data").unwrap_or(payload);
    Uuid::parse_str(data.get(key)?.as_str()?.trim()).ok()
}

/// Queues `work` for each of `projects`, until the run's deadline passes.
async fn queue_each<F, Fut>(
    pool: &PgPool,
    projects: &[Uuid],
    ctx: &WorkerJobContext,
    work: F,
) -> usize
where
    F: Fn(PgPool, Uuid) -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let mut queued = 0;
    for project_id in projects {
        if ctx.deadline.has_passed() {
            break;
        }
        queued += usize::from(work(pool.clone(), *project_id).await);
    }
    queued
}

#[async_trait]
impl DomainJobExecutor for DataSecurityExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let pool = &self.deps.pool;
        let failed = |error: String| HandlerError::Failed(error);
        match spec.name {
            DISCOVER_JOB => {
                if self.are_data_stores_off().await {
                    return Ok(done(
                        0,
                        "Data Security and Data Observability are off".into(),
                    ));
                }
                let projects = discovery_projects(pool)
                    .await
                    .map_err(|error| failed(error.to_string()))?;
                let queued = queue_each(pool, &projects, ctx, |pool, id| async move {
                    queue_discovery(&pool, id).await
                })
                .await;
                Ok(done(
                    queued,
                    format!("Queued the discovery of {queued} projects"),
                ))
            }
            EVALUATE_ALL_JOB => {
                if self.is_data_security_off().await {
                    return Ok(done(0, "Data Security is off".into()));
                }
                let projects = evaluation_projects(pool)
                    .await
                    .map_err(|error| failed(error.to_string()))?;
                let queued = queue_each(pool, &projects, ctx, |pool, id| async move {
                    queue_evaluation(&pool, id).await
                })
                .await;
                Ok(done(
                    queued,
                    format!("Queued the evaluation of {queued} projects"),
                ))
            }
            DISCOVER_PROJECT_JOB => {
                let Some(project_id) = id_in(&ctx.payload, "projectId") else {
                    return Ok(done(0, "The job names no project".into()));
                };
                let result = discover_project(&self.deps, project_id, Utc::now())
                    .await
                    .map_err(failed)?;
                Ok(done(
                    result.found,
                    format!(
                        "Project {project_id}: {} stores found, {} new, {} archived",
                        result.found, result.created, result.archived
                    ),
                ))
            }
            EVALUATE_PROJECT_JOB => {
                let Some(project_id) = id_in(&ctx.payload, "projectId") else {
                    return Ok(done(0, "The job names no project".into()));
                };
                let result = evaluate_project(&self.deps, project_id, Utc::now())
                    .await
                    .map_err(failed)?;
                Ok(done(
                    result.stores,
                    format!(
                        "Project {project_id}: {} stores evaluated, {} issues opened, {} resolved",
                        result.stores, result.opened, result.closed
                    ),
                ))
            }
            GROUP_ISSUES_JOB => {
                let Some(project_id) = id_in(&ctx.payload, "projectId") else {
                    return Ok(done(0, "The job names no project".into()));
                };
                let grouper = Grouper {
                    service: &self.deps.service,
                    pool,
                    clickhouse: self.deps.clickhouse.as_ref(),
                };
                let outcome = grouper
                    .group_project(project_id, Utc::now())
                    .await
                    .map_err(failed)?;
                Ok(done(
                    outcome.open_groups,
                    format!(
                        "Project {project_id}: {} open groups, {} made, {} changed, {} deleted, {} issues moved",
                        outcome.open_groups,
                        outcome.created,
                        outcome.updated,
                        outcome.deleted,
                        outcome.issues_moved
                    ),
                ))
            }
            NOTIFY_OWNERS_JOB => {
                let payload = ctx.payload.get("data").unwrap_or(&ctx.payload);
                let Some(notice) = HeldOwnerNotice::read(payload) else {
                    return Ok(done(0, "The job holds no notice".into()));
                };
                let store = notice.data_store_id;
                let outcome = owner_notice::send(&self.deps, &notice, Utc::now())
                    .await
                    .map_err(|error| failed(error.to_string()))?;
                Ok(match outcome {
                    NoticeOutcome::Sent { emailed } => done(
                        emailed,
                        format!("Emailed {emailed} owners of store {store}"),
                    ),
                    NoticeOutcome::Waiting => done(
                        0,
                        format!("The owners' email of store {store} waits for OneUptime AI's work"),
                    ),
                    NoticeOutcome::Nothing => done(
                        0,
                        format!("The owners' email of store {store} has nothing to send"),
                    ),
                })
            }
            SCAN_DUE_STORES_JOB => {
                if self.is_data_security_off().await {
                    return Ok(done(0, "Data Security is off".into()));
                }
                let queued = queue_due_scans(pool, Utc::now())
                    .await
                    .map_err(|error| failed(error.to_string()))?;
                Ok(done(
                    usize::try_from(queued).unwrap_or(usize::MAX),
                    format!("Queued the scan of {queued} stores"),
                ))
            }
            SCAN_STORE_JOB => {
                let (Some(project_id), Some(data_store_id)) = (
                    id_in(&ctx.payload, "projectId"),
                    id_in(&ctx.payload, "dataStoreId"),
                ) else {
                    return Ok(done(0, "The job names no store".into()));
                };
                let guard = server_database_host_guard(&self.deps);
                let previous = self.deps.env.previous_encryption_secret();
                let scan = ScanContext {
                    pool,
                    service: &self.deps.service,
                    guard: &guard,
                    secrets: (self.deps.service.encryption_secret(), previous.as_deref()),
                    trial_gate: self.deps.trial_gate.as_ref(),
                };
                Ok(
                    match scan_store(&scan, project_id, data_store_id)
                        .await
                        .map_err(failed)?
                    {
                        ScanOutcome::Read { tables, findings } => done(
                            usize::try_from(findings).unwrap_or(usize::MAX),
                            format!(
                                "Store {data_store_id}: {tables} tables read, {findings} findings"
                            ),
                        ),
                        ScanOutcome::NotRead(why) => {
                            done(0, format!("Store {data_store_id} was not read: {why}"))
                        }
                        ScanOutcome::NotScanned => {
                            done(0, format!("Store {data_store_id} is not one to scan now"))
                        }
                    },
                )
            }
            SCAN_TELEMETRY_JOB => {
                if self.is_data_security_off().await {
                    return Ok(done(0, "Data Security is off".into()));
                }
                let projects = telemetry_scan_projects(pool, Utc::now())
                    .await
                    .map_err(|error| failed(error.to_string()))?;
                let queued = queue_each(pool, &projects, ctx, |pool, id| async move {
                    queue_telemetry_scan(&pool, id).await
                })
                .await;
                Ok(done(
                    queued,
                    format!("Queued telemetry scans for {queued} projects"),
                ))
            }
            SCAN_PROJECT_TELEMETRY_JOB => {
                if self.is_data_security_off().await {
                    return Ok(done(0, "Data Security is off".into()));
                }
                let Some(project_id) = id_in(&ctx.payload, "projectId") else {
                    return Ok(done(0, "The job names no project".into()));
                };
                let outcome = scan_project_telemetry_job(&self.deps, project_id, Utc::now())
                    .await
                    .map_err(failed)?;
                Ok(done(
                    outcome.stores_scanned,
                    format!(
                        "Project {project_id}: {} telemetry stores scanned, {} findings ({} new)",
                        outcome.stores_scanned, outcome.findings_written, outcome.findings_created
                    ),
                ))
            }
            other => Err(failed(format!("{other} is no job of Data Security's"))),
        }
    }
}
