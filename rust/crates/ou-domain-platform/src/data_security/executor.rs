//! Runs Data Security's jobs (Node's `Workers/Jobs/DataSecurity/DataSecurityJobs.ts` at
//! `9d77202ce4e`).
//!
//! - Every 15 minutes, each project's stores are discovered from inventory, the Database
//!   product and the service map.
//! - Every day, every project with a store and checks on is evaluated, so accepted risks expire
//!   and stale data ages into its check on time even when nothing was scanned.
//! - Once a store is evaluated, what its new issues start elsewhere is started, and its owners are
//!   emailed ([`super::opened_issues`]).
//! - The alert of an issue that is no longer open is resolved ([`super::issue_alerts`]).
//! - A little after each evaluation, the project's issues are grouped by what made them.
//! - Every five minutes the stores whose content is due are claimed, and each is sampled by a job
//!   of its own ([`super::content_scan`]).
//! - Every five minutes the projects whose cloud's activity log says a store changed are found,
//!   and a job each writes what it says of a sensitive store into Security Events
//!   ([`super::change_signals`]).
//! - Once a project keeps no masked samples, its findings are emptied of them
//!   ([`crate::kept_by_choice`]).
//!
//! While Data Security is switched off on the server its schedules queue nothing; discovery goes
//! on until Data Observability is off too, as the stores it finds are the databases and buckets
//! Data Observability suggests and watches.

use super::ai::owner_notice::{self, NoticeOutcome};
use super::change_signals::{projects_to_record, record_store_changes};
use super::cloud::runner::{due_connections, read_connection, ConnectionReadOutcome};
use super::content_scan::runner::{queue_due_scans, scan_store, ScanContext, ScanOutcome};
use super::discovery::discover_project;
use super::evaluator::evaluate_project;
use super::grouper::Grouper;
use super::issue_alerts::{self, IssuesClosed, ISSUES_CLOSED_JOB};
use super::jobs::{
    queue_connection_read, queue_discovery, queue_evaluation, queue_store_changes,
    queue_telemetry_scan, read_connection_read_account_ids, HeldOwnerNotice, DISCOVER_PROJECT_JOB,
    EMAIL_OWNERS_JOB, EMPTY_MASKED_SAMPLES_JOB, EVALUATE_PROJECT_JOB, GROUP_ISSUES_JOB,
    NOTIFY_OWNERS_JOB, OWNER_NOTICE_WAIT, READ_CONNECTION_JOB, READ_DUE_CONNECTIONS_JOB,
    RECORD_PROJECT_STORE_CHANGES_JOB, RECORD_STORE_CHANGES_JOB, SCAN_PROJECT_TELEMETRY_JOB,
    SCAN_STORE_JOB,
};
use super::opened_issues::{self, IssuesOpened, ISSUES_OPENED_JOB};
use super::schedules::{discovery_projects, evaluation_projects};
use super::telemetry::scanner::{scan_project_telemetry_job, telemetry_scan_projects};
use crate::data_observability::collection::DatabaseHostGuard;
use crate::data_observability::store_scanner::server_database_host_guard;
use crate::kept_by_choice::empty_masked_samples;
use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::job_with_record::take_gathered;
use ou_db_pg::server_products::{
    off_product_of_record_table, ProductKey, ServerProductsOff, ServerProductsSource,
};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_workers::catalog::{DomainJobExecutor, JobDomain, JobExecutionResult, JobKind, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::support::ExecutorDeps;
use ou_workers::queues::QueueName;
use serde::Deserialize as _;
use serde_json::Value;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// Finds each project's stores every quarter of an hour.
pub const DISCOVER_JOB: &str = "DataSecurity:Discover";
/// Evaluates every project's stores once a day.
pub const EVALUATE_ALL_JOB: &str = "DataSecurity:EvaluateAll";
/// Claims the stores whose content is due, every five minutes.
pub const SCAN_DUE_STORES_JOB: &str = "DataSecurity:ScanDueStores";
/// Queues a telemetry scan for every eligible project with recent telemetry.
pub const SCAN_TELEMETRY_JOB: &str = "DataSecurity:ScanTelemetry";

/// The jobs [`DataSecurityExecutor`] runs, beside [`JOBS_NODE_DID_NOT_HAVE`].
pub const JOBS: [&str; 14] = [
    DISCOVER_JOB,
    DISCOVER_PROJECT_JOB,
    EVALUATE_ALL_JOB,
    EVALUATE_PROJECT_JOB,
    GROUP_ISSUES_JOB,
    NOTIFY_OWNERS_JOB,
    READ_CONNECTION_JOB,
    READ_DUE_CONNECTIONS_JOB,
    RECORD_PROJECT_STORE_CHANGES_JOB,
    RECORD_STORE_CHANGES_JOB,
    SCAN_DUE_STORES_JOB,
    SCAN_PROJECT_TELEMETRY_JOB,
    SCAN_STORE_JOB,
    SCAN_TELEMETRY_JOB,
];

/// A job of Data Security that is queued for one project.
pub(super) const fn one_off(name: &'static str) -> JobSpec {
    JobSpec {
        name,
        domain: JobDomain::DataSecurity,
        kind: JobKind::OneOff,
        queue: QueueName::Worker,
        timeout_ms: 600_000,
        allow_overlap: false,
        is_enterprise: false,
    }
}

/// What it does in jobs of their own that Node did as an issue opened or closed, or did not do.
pub static JOBS_NODE_DID_NOT_HAVE: [JobSpec; 4] = [
    one_off(ISSUES_OPENED_JOB),
    one_off(ISSUES_CLOSED_JOB),
    one_off(EMAIL_OWNERS_JOB),
    one_off(EMPTY_MASKED_SAMPLES_JOB),
];

/// Runs [`JOBS`] and [`JOBS_NODE_DID_NOT_HAVE`].
#[derive(Debug)]
pub struct DataSecurityExecutor {
    deps: ExecutorDeps,
    products: ServerProductsSource,
    clouds: Option<Arc<Clouds>>,
    host_guard: Option<Arc<dyn DatabaseHostGuard>>,
}

impl DataSecurityExecutor {
    /// Runs them with `deps`.
    pub fn new(deps: ExecutorDeps) -> Self {
        // The server says at its start what it refuses in its environment.
        let products = ServerProductsSource::from_env(&deps.env, &mut Vec::new());
        let clouds = Clouds::new(Arc::clone(&deps.env), Some(Arc::clone(&deps.cache)))
            .ok()
            .map(Arc::new);
        Self {
            deps,
            products,
            clouds,
            host_guard: None,
        }
    }

    /// Replaces the cloud client bundle (tests inject local HTTP endpoints).
    #[must_use]
    pub fn with_clouds(mut self, clouds: Arc<Clouds>) -> Self {
        self.clouds = Some(clouds);
        self
    }

    /// Replaces the database/search host egress guard (tests inject a guard that admits
    /// local mock servers).
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn with_host_guard(mut self, guard: Arc<dyn DatabaseHostGuard>) -> Self {
        self.host_guard = Some(guard);
        self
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

impl DataSecurityExecutor {
    async fn execute_read_due_connections(
        &self,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        if self.are_data_stores_off().await {
            return Ok(done(
                0,
                "Data Security and Data Observability are off".into(),
            ));
        }
        let pool = &self.deps.pool;
        let due = due_connections(pool, self.deps.clickhouse.as_ref(), Utc::now())
            .await
            .map_err(|error| HandlerError::caused_by(&error))?;
        let mut queued = 0usize;
        for item in &due {
            if ctx.deadline.has_passed() {
                break;
            }
            if queue_connection_read(
                pool,
                item.project_id,
                item.cloud_connection_id,
                item.account_ids.as_deref(),
            )
            .await
            {
                queued += 1;
            }
        }
        Ok(done(
            queued,
            format!("Queued configuration reads for {queued} cloud connections"),
        ))
    }

    async fn execute_read_connection(
        &self,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let (Some(project_id), Some(cloud_connection_id)) = (
            id_in(&ctx.payload, "projectId"),
            id_in(&ctx.payload, "cloudConnectionId"),
        ) else {
            return Ok(done(0, "The job names no cloud connection".into()));
        };
        let payload = ctx.payload.get("data").unwrap_or(&ctx.payload);
        let account_ids = read_connection_read_account_ids(payload);
        let fallback_clouds;
        let clouds = match self.clouds.as_deref() {
            Some(c) => c,
            None => {
                let cache = Arc::clone(&self.deps.cache);
                fallback_clouds = Clouds::new(Arc::clone(&self.deps.env), Some(cache))
                    .map_err(HandlerError::Failed)?;
                &fallback_clouds
            }
        };
        let scope = (!account_ids.is_empty()).then_some(account_ids.as_slice());
        let outcome = read_connection(
            &self.deps,
            clouds,
            project_id,
            cloud_connection_id,
            scope,
            Utc::now(),
        )
        .await
        .map_err(HandlerError::Failed)?;
        Ok(match outcome {
            ConnectionReadOutcome::Skipped => done(
                0,
                format!("Connection {cloud_connection_id} skipped (disabled or Data Security off)"),
            ),
            ConnectionReadOutcome::Recorded {
                stores_recorded,
                requests_made,
                complete,
            } => done(
                stores_recorded,
                format!(
                    "Connection {cloud_connection_id}: {stores_recorded} stores read ({requests_made} requests, complete={complete})"
                ),
            ),
            ConnectionReadOutcome::Failed {
                error,
                requests_made,
            } => done(
                0,
                format!(
                    "Connection {cloud_connection_id} failed after {requests_made} requests: {error}"
                ),
            ),
        })
    }

    async fn execute_scan_store(
        &self,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let (Some(project_id), Some(data_store_id)) = (
            id_in(&ctx.payload, "projectId"),
            id_in(&ctx.payload, "dataStoreId"),
        ) else {
            return Ok(done(0, "The job names no store".into()));
        };
        let default_guard = server_database_host_guard(&self.deps);
        let guard: &dyn DatabaseHostGuard = match self.host_guard.as_deref() {
            Some(custom) => custom,
            None => &default_guard,
        };
        let previous = self.deps.env.previous_encryption_secret();
        let is_billing_enabled =
            self.deps
                .env
                .parse_switch("BILLING_ENABLED", false, true, &mut Vec::new());
        let scan = ScanContext {
            pool: &self.deps.pool,
            service: &self.deps.service,
            guard,
            secrets: (self.deps.service.encryption_secret(), previous.as_deref()),
            trial_gate: self.deps.trial_gate.as_ref(),
            clouds: self.clouds.as_deref(),
            is_billing_enabled,
            env: Some(&self.deps.env),
        };
        Ok(
            match scan_store(&scan, project_id, data_store_id)
                .await
                .map_err(HandlerError::Failed)?
            {
                ScanOutcome::Read { tables, findings } => done(
                    usize::try_from(findings).unwrap_or(usize::MAX),
                    format!("Store {data_store_id}: {tables} tables read, {findings} findings"),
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
}

/// The cloud's activity log is kept in ClickHouse.
const NO_CLICKHOUSE: &str = "ClickHouse is not configured";
const ANOTHER_RUN_HAS_THEM: &str = "Another run has the issues";

impl DataSecurityExecutor {
    async fn execute_record_store_changes(
        &self,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        if self.is_data_security_off().await {
            return Ok(done(0, "Data Security is off".into()));
        }
        let Some(clickhouse) = &self.deps.clickhouse else {
            return Ok(done(0, NO_CLICKHOUSE.into()));
        };
        let projects = projects_to_record(clickhouse, Utc::now())
            .await
            .map_err(HandlerError::Failed)?;
        let queued = queue_each(&self.deps.pool, &projects, ctx, |pool, id| async move {
            queue_store_changes(&pool, id).await
        })
        .await;
        Ok(done(
            queued,
            format!("Queued the store changes of {queued} projects"),
        ))
    }

    /// What a job was told of a store's issues, with all it gathered since: what opens or closes
    /// on the store from here on is the next job's. None when another run of it has that.
    async fn gathered(&self, ctx: &WorkerJobContext) -> Result<Option<Value>, HandlerError> {
        let gathered = take_gathered(&self.deps.pool, QueueName::Worker.as_str(), &ctx.payload)
            .await
            .map_err(|error| HandlerError::caused_by(&error))?;
        Ok(gathered.map(|mut payload| match payload.get_mut("data") {
            Some(data) => data.take(),
            None => payload,
        }))
    }

    async fn execute_issues_opened(
        &self,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let failed = |error: String| HandlerError::Failed(error);
        let Some(data) = self.gathered(ctx).await? else {
            return Ok(done(0, ANOTHER_RUN_HAS_THEM.into()));
        };
        let opened = IssuesOpened::deserialize(data).map_err(|error| failed(error.to_string()))?;
        let through = opened_issues::run(&self.deps, &opened, ctx.is_last_attempt())
            .await
            .map_err(failed)?;
        Ok(done(
            through,
            format!(
                "Store {}: {through} of {} issues that opened or became worse have what they start elsewhere",
                opened.data_store_id,
                opened.issue_ids.len()
            ),
        ))
    }

    async fn execute_issues_closed(
        &self,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let failed = |error: String| HandlerError::Failed(error);
        let Some(data) = self.gathered(ctx).await? else {
            return Ok(done(0, ANOTHER_RUN_HAS_THEM.into()));
        };
        let closed = IssuesClosed::deserialize(data).map_err(|error| failed(error.to_string()))?;
        let (service, pool) = (&self.deps.service, &self.deps.pool);
        let resolved = issue_alerts::run(service, pool, &closed, ctx.is_last_attempt())
            .await
            .map_err(failed)?;
        let resolved = usize::try_from(resolved).unwrap_or(usize::MAX);
        Ok(done(
            resolved,
            format!(
                "Project {}: {resolved} alerts of {} closed issues resolved",
                closed.project_id,
                closed.issues.len()
            ),
        ))
    }

    async fn execute_notify_owners(
        &self,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let Some(data) = self.gathered(ctx).await? else {
            return Ok(done(0, ANOTHER_RUN_HAS_THEM.into()));
        };
        let Some(notice) = HeldOwnerNotice::read(&data) else {
            return Ok(done(0, "The job holds no notice".into()));
        };
        let store = notice.data_store_id;
        let outcome = owner_notice::send(&self.deps, &notice, ctx, Utc::now())
            .await
            .map_err(HandlerError::Failed)?;
        match outcome {
            NoticeOutcome::Sent { emailed } => Ok(done(
                emailed,
                format!("Emailed {emailed} owners of store {store}"),
            )),
            NoticeOutcome::Waiting => Err(HandlerError::NotItsTurn {
                wait: OWNER_NOTICE_WAIT,
                reason: format!("the owners' email of store {store} waits for OneUptime AI's work"),
            }),
            NoticeOutcome::Nothing => Ok(done(
                0,
                format!("The owners' email of store {store} has nothing to send"),
            )),
        }
    }

    async fn execute_record_project_store_changes(
        &self,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        if self.is_data_security_off().await {
            return Ok(done(0, "Data Security is off".into()));
        }
        let Some(project_id) = id_in(&ctx.payload, "projectId") else {
            return Ok(done(0, "The job names no project".into()));
        };
        let Some(clickhouse) = &self.deps.clickhouse else {
            return Ok(done(0, NO_CLICKHOUSE.into()));
        };
        let changes = record_store_changes(&self.deps, clickhouse, project_id)
            .await
            .map_err(HandlerError::Failed)?;
        Ok(done(
            changes.recorded,
            format!(
                "Project {project_id}: {} changes read, {} of a known store, {} security events written",
                changes.read, changes.matched, changes.recorded
            ),
        ))
    }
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
                    code_tasks: None,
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
            ISSUES_OPENED_JOB => self.execute_issues_opened(ctx).await,
            ISSUES_CLOSED_JOB => self.execute_issues_closed(ctx).await,
            EMAIL_OWNERS_JOB | NOTIFY_OWNERS_JOB => self.execute_notify_owners(ctx).await,
            EMPTY_MASKED_SAMPLES_JOB => {
                let Some(project_id) = id_in(&ctx.payload, "projectId") else {
                    return Ok(done(0, "The job names no project".into()));
                };
                let emptied = empty_masked_samples(pool, project_id)
                    .await
                    .map_err(|error| failed(error.to_string()))?;
                Ok(done(
                    usize::try_from(emptied).unwrap_or(usize::MAX),
                    format!("Project {project_id}: {emptied} findings emptied of their samples"),
                ))
            }
            READ_DUE_CONNECTIONS_JOB => self.execute_read_due_connections(ctx).await,
            READ_CONNECTION_JOB => self.execute_read_connection(ctx).await,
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
            SCAN_STORE_JOB => self.execute_scan_store(ctx).await,
            RECORD_STORE_CHANGES_JOB => self.execute_record_store_changes(ctx).await,
            RECORD_PROJECT_STORE_CHANGES_JOB => {
                self.execute_record_project_store_changes(ctx).await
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
