//! The background jobs (`ou_workers`): Node's queue workers and cron jobs,
//! on Node's queues and schedules in PostgreSQL (#14114), as the Node app's
//! Workers feature set runs them on BullMQ.
//!
//! They start once the boot's steps are done, with all 351 core job executors,
//! all 6 background queue consumers (`MarketingEvent`, `AuditLogWrite`,
//! `RecordCreatedFollowUp`, `AIInvestigation`, `Telemetry`, `SessionReplay`),
//! `ou-monitor`'s `MonitorIngest` / `TelemetryMonitorEvaluation` consumers and
//! `IncomingRequestMonitor:CheckHeartbeat` sweep, `Workflow` / `Runbook` job
//! executors, Enterprise worker jobs (when running Enterprise), and the local
//! `ServerAlerts:Standby` 1-minute failover timer.
//!
//! Scheduled run history is recorded in Valkey (`ValkeyRunRecorder`) in HA mode
//! so OneUptime Health reads one history across replicas, or in-process
//! (`InMemoryRunRecorder`) in single-node zero-Valkey mode. They are worked
//! until the server begins to shut down (the binary turns the runtime's gate to
//! `ShuttingDown`); then no job is taken, and the running ones are drained for
//! as long as the process lives.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use ou_base_api::{AuthResolver, PgAuthResolver};
use ou_cache::{CacheBackend, DistributedLock};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::monitor_metric_retention::MonitorMetricRetention;
use ou_db_pg::server_products::ServerProducts;
use ou_domain_platform::data_observability::bi_refresh_check::check_all_bi_refreshes;
use ou_domain_platform::data_observability::metric_rows::{
    MetricDefinition, MetricRowsWriter, MetricWriteError,
};
use ou_domain_platform::data_observability::pipeline_schedule_check::check_all_pipelines;
use ou_domain_platform::data_observability::product_check::check_all_products;
use ou_domain_platform::data_observability::reconciliation_compare::compare_all_reconciliations;
use ou_frontend_host::spa::ProductBrandingProvider;
use ou_monitor::edge::KnownKeys;
use ou_monitor::evaluator::{CoreStatusWriter, PgMonitorEvaluator};
use ou_monitor::incoming_jobs::{CheckHeartbeat, IncomingRequestJob};
use ou_monitor::incoming_secrets::SecretGate;
use ou_monitor::ingest_jobs::{IngestJob, ProbeCheckJob};
use ou_monitor::monitor_keys::{KeySecrets, MonitorKeys};
use ou_monitor::records::MonitorRecords;
use ou_monitor::telemetry_monitor::{
    register_telemetry_monitor_evaluation, register_telemetry_monitor_executor,
    IncomingEmailIngestJob, ServerMonitorIngestJob, TelemetryMonitorEvaluator,
    TelemetryMonitorSweepExecutor,
};
use ou_runbook::{PgRunbookServerState, RunbookJobExecutor};
use ou_runtime::{GateState, StartupGate};
use ou_security::{CacheRateLimitStore, RateLimitStore};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, JobDictionary, WorkerJobContext};
use ou_workers::execution::{
    InMemoryRunRecorder, JobDeadline, NoopBootMigrationHooks, PgCronLeaseStore,
    ScheduledJobRunRecorder,
};
use ou_workers::owner_dispatch::{
    all_owner_notification_jobs, OwnerNotificationDispatcher, OwnerProductGate, PgOwnerProbeRunner,
};
use ou_workers::queues::QueueName;
use ou_workers::{
    register_executors, register_queue_consumers, BrandingSource, CacheServerAlertsCheckStore,
    DriverSettings, ExecutorDeps, OneUptimeBranding, PgProcessRegistry, PgQueueBackend,
    ValkeyRunRecorder, WorkerConfig, WorkerError, WorkerRunReport, WorkerRuntime,
};
use ou_workflow::WorkflowJobExecutor;
use serde_json::json;
use sqlx::PgPool;
use tokio::task::JoinHandle;

use crate::enterprise::EnterpriseBranding;
use crate::features::Composition;
use crate::{auth, core_domain, health};

/// How often the workers look whether the server has begun to shut down.
const SHUTDOWN_LOOK_EVERY: Duration = Duration::from_millis(250);

/// Lease key for `ServerAlerts:Standby` (`InstanceHealthLock`).
const SERVER_ALERTS_LEASE_KEY: &str = "mutex:instance-health-server-alerts";

/// Lease TTL for `ServerAlerts:Standby` (15 minutes, matching Node's `INSTANCE_HEALTH_LEASE_TTL_IN_SECONDS`).
const SERVER_ALERTS_LEASE_TTL: Duration = Duration::from_secs(15 * 60);

/// Name of the queue-driven master-admin alert job that standby backs up.
const SERVER_ALERTS_TELL_MASTER_ADMINS: &str = "ServerAlerts:TellMasterAdmins";

/// The background jobs, running.
#[derive(Debug)]
pub struct BackgroundJobs {
    /// Their queues and schedules.
    pub runtime: Arc<WorkerRuntime>,
    /// What works them: what it did, once the server has shut down.
    pub driver: JoinHandle<Result<WorkerRunReport, WorkerError>>,
}

/// The owner notification jobs' product gate (Node's `isOwnerWorkOff`): a
/// job whose owner table's products are all switched off on this server is
/// not run (`ServerProducts.getOffProductOfServerWorkTable`). What is off is
/// read as `ServerProducts` reads it: "everything on" when it cannot be read.
#[derive(Debug, Clone)]
pub struct ServerProductsGate(pub ServerProducts);

#[async_trait]
impl OwnerProductGate for ServerProductsGate {
    async fn is_table_off(&self, table_name: &str) -> Result<bool, String> {
        Ok(self
            .0
            .off_product_of_server_work_table(table_name)
            .await
            .is_some())
    }
}

/// Makes the job queue's tables in `pool`'s database where they are not
/// yet, whatever the role: the probes queue their results there, the queue
/// sizes are read there, and the background jobs are worked from there.
pub async fn ensure_queue(pool: &PgPool) -> Result<(), String> {
    PgQueueBackend::new(pool.clone())
        .ensure_schema()
        .await
        .map_err(queue_not_made)
}

/// Why the job queue's tables are not there, for the boot step, which is
/// tried again.
fn queue_not_made(error: WorkerError) -> String {
    format!("the job queue's tables cannot be made: {error}")
}

/// Starts the background jobs of `composition`'s server on its PostgreSQL job
/// queue and active cache backend (Valkey in HA mode, [`ou_cache::LocalCacheBackend`]
/// in single-node mode), building a standalone `PgAuthResolver` for internal
/// monitor-status writes when the caller does not hold the shared resolver yet.
pub async fn start(composition: &Composition) -> Result<BackgroundJobs, String> {
    let settings = auth::auth_settings(
        &composition.env,
        &composition.env_names,
        &composition.edition,
    );
    let resolver = Arc::new(
        PgAuthResolver::with_signing_key(
            composition.datastores.postgres.clone(),
            settings,
            String::new(),
        )
        .with_shared_cache(composition.datastores.cache_backend()),
    );
    start_with_auth(composition, resolver).await
}

/// Starts the background jobs of `composition`'s server on its PostgreSQL job
/// queue (its tables made: [`ensure_queue`]) and active cache/lock backend:
/// all 351 core executors, all 6 background queue consumers, `ou-monitor`'s
/// `MonitorIngest` / `TelemetryMonitorEvaluation` consumers and
/// `IncomingRequestMonitor:CheckHeartbeat`, `Workflow` / `Runbook` executors,
/// `ValkeyRunRecorder` (or `InMemoryRunRecorder` in single-node mode), the
/// local `ServerAlerts:Standby` timer, the boot, and the driver.
pub async fn start_with_auth(
    composition: &Composition,
    auth_resolver: Arc<dyn AuthResolver>,
) -> Result<BackgroundJobs, String> {
    let env = &composition.env;
    let pool = composition.datastores.postgres.clone();
    let queue = PgQueueBackend::new(pool.clone());
    let mut config = WorkerConfig::from_env(env);
    // The edition the server runs, as its boot decided it (#14063).
    config.ee_enabled = composition.edition.is_enterprise();
    let mut warnings = std::mem::take(&mut config.warnings);
    let announces = env.parse_switch(
        "CACHE_GENERATIONS_PUBSUB_ENABLED",
        true,
        false,
        &mut warnings,
    );
    // The products this server switches off (`SERVER_PRODUCTS`,
    // `DISABLE_TELEMETRY_INGESTION` and what an admin saved), as Node's
    // `ServerProducts` reads them.
    let server_products =
        ServerProducts::from_env(composition.database.service(), env, &mut warnings);
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    let app_cache = composition.datastores.app_cache();
    let cache: Arc<dyn CacheBackend> = composition.datastores.cache_backend();
    let lock: Arc<dyn DistributedLock> = composition.datastores.distributed_lock();
    let run_recorder: Arc<dyn ScheduledJobRunRecorder> = match &composition.datastores.cache {
        Some(valkey) => Arc::new(ValkeyRunRecorder::new(valkey.client().clone())),
        None => Arc::new(InMemoryRunRecorder::default()),
    };
    let runtime = Arc::new(WorkerRuntime::new(
        config,
        Arc::new(queue),
        Arc::new(PgCronLeaseStore::new(pool.clone())),
        Arc::clone(&cache),
        Arc::new(PgProcessRegistry::new(pool.clone())),
        run_recorder,
        Arc::new(OwnerNotificationDispatcher::new(
            all_owner_notification_jobs(),
            Arc::new(PgOwnerProbeRunner::new(pool.clone())),
            Arc::new(ServerProductsGate(server_products.clone())),
        )),
    ));

    // Monitor evaluation stack (`ou-monitor`): status timeline writes go
    // through `CoreStatusWriter` on `PgCoreStore` + active distributed locks.
    let core_state = core_domain::state(
        &composition.config,
        env,
        &composition.datastores,
        &composition.database,
        &composition.edition,
        Arc::clone(&auth_resolver),
        Arc::clone(&app_cache),
    );
    let evaluator = PgMonitorEvaluator::new(
        pool.clone(),
        Arc::new(CoreStatusWriter::new(core_state)),
        MonitorRecords::new(pool.clone(), composition.database.service(), env),
        Arc::clone(&lock),
    );
    let telemetry_evaluator = Arc::new(TelemetryMonitorEvaluator::new(
        pool.clone(),
        composition.datastores.clickhouse.clone(),
        evaluator.clone(),
    ));
    let db_config = composition.database.config();
    let key_secrets = KeySecrets::new(
        db_config.encryption_secret,
        db_config.previous_encryption_secret,
    );
    let known_keys = KnownKeys::new(Arc::clone(&cache));
    let monitor_keys = MonitorKeys::new(pool.clone(), key_secrets.clone());
    let probe_check_job: Arc<dyn IngestJob> = Arc::new(ProbeCheckJob::new(evaluator.clone()));
    let incoming_request_job: Arc<dyn IngestJob> = Arc::new(
        IncomingRequestJob::new(
            evaluator.clone(),
            monitor_keys.clone(),
            SecretGate::new(pool.clone(), key_secrets.clone(), Some(Arc::clone(&lock))),
        )
        .with_known_keys(known_keys.clone()),
    );
    let server_monitor_job: Arc<dyn IngestJob> = Arc::new(ServerMonitorIngestJob::new(
        evaluator.clone(),
        monitor_keys.clone(),
    ));
    let incoming_email_job: Arc<dyn IngestJob> =
        Arc::new(IncomingEmailIngestJob::new(evaluator.clone(), monitor_keys));
    let check_heartbeat = CheckHeartbeat::new(
        pool.clone(),
        evaluator,
        Arc::clone(&cache),
        Arc::clone(&lock),
    )
    .with_known_keys(known_keys, key_secrets);

    let workflow_engine = crate::workflow::engine(&composition.datastores, &composition.database);
    let workflow_executor = Arc::new(WorkflowJobExecutor::new(workflow_engine));

    let runbook_limits: Arc<dyn RateLimitStore> = Arc::new(CacheRateLimitStore::new(app_cache));
    let pg_runbook =
        PgRunbookServerState::new(pool.clone(), Some(auth_resolver), Some(runbook_limits));
    let runbook_executor = Arc::new(RunbookJobExecutor::with_pg_store(
        pg_runbook.engine(),
        pg_runbook.store(),
    ));

    let deps = executor_deps(composition, announces);
    let mut executors = DomainExecutorRegistry::ported_only();
    register_executors(&mut executors, &deps);
    ou_domain_incidents::register_executors(&mut executors, &deps);
    ou_domain_core::register_executors(&mut executors, &deps);
    ou_telemetry_jobs::register_executors(&mut executors, &deps);
    ou_monitor::incoming_jobs::register_executors(&mut executors, check_heartbeat);
    register_telemetry_monitor_executor(&mut executors, Arc::clone(&telemetry_evaluator));
    executors.register_job(
        "TelemetryMonitor:MonitorTelemetryMonitor",
        Arc::new(TelemetryMonitorSweepExecutor::new(Arc::clone(
            &telemetry_evaluator,
        ))),
    );
    register_data_observability_executors(
        &mut executors,
        pool.clone(),
        composition.datastores.clickhouse.clone(),
        server_products,
    );
    crate::enterprise::register_worker_jobs(
        composition.edition.module(),
        &mut executors,
        &deps,
        env,
        &composition.datastores,
    );
    runtime.init_catalog(executors).await.map_err(not_started)?;
    ou_monitor::ingest_jobs::register(
        &runtime,
        &[
            probe_check_job,
            incoming_request_job,
            server_monitor_job,
            incoming_email_job,
        ],
    );
    register_telemetry_monitor_evaluation(&runtime, telemetry_evaluator);
    workflow_executor.register_on(&runtime);
    runbook_executor.register_on(&runtime);
    register_queue_consumers(&runtime, &deps);

    // Start the local 1-minute `ServerAlerts:Standby` failover timer outside
    // the queue subsystem (Node's `startServerAlertsStandby`). Hold only the
    // dictionary (not `Arc<WorkerRuntime>`) so the timer task never creates a
    // reference cycle with `WorkerRuntime::basic_cron`.
    let standby_store = Arc::new(CacheServerAlertsCheckStore::new(Arc::clone(&cache)));
    let dictionary_for_standby = Arc::clone(runtime.dictionary());
    let lock_for_standby = Arc::clone(&lock);
    runtime
        .start_server_alerts_standby(standby_store, Utc::now(), move || {
            let dictionary = Arc::clone(&dictionary_for_standby);
            let lock = Arc::clone(&lock_for_standby);
            async move { run_standby_server_alerts(&dictionary, lock.as_ref()).await }
        })
        .map_err(not_started)?;

    // Warn if legacy Node/BullMQ queued or active jobs are still present in Valkey
    // during a Node-to-Rust worker cutover (#14095).
    if let Some(valkey) = &composition.datastores.cache {
        let _ = ou_workers::bullmq_cutover::warn_on_legacy_bullmq_backlog(valkey).await;
    }

    // PostgreSQL answered: the catalog's jobs are on its queue.
    let clickhouse = health::check_clickhouse(&composition.datastores.clickhouse)
        .await
        .is_ok();
    runtime
        .boot(true, clickhouse, &NoopBootMigrationHooks, &[])
        .await
        .map_err(not_started)?;
    let settings = DriverSettings::for_shutdown_within(Duration::from_millis(
        composition.config.graceful_shutdown_timeout_ms,
    ));
    let driver = drive(
        Arc::clone(&runtime),
        settings,
        shutting_down(composition.gate.clone()),
    );
    Ok(BackgroundJobs { runtime, driver })
}

/// What the ported jobs' executors read and write through: `composition`'s
/// PostgreSQL, records' service, ClickHouse, active cache backend (plus the
/// concrete Valkey handle when running in HA mode), the name the product goes
/// by, the server's environment and whether it bills its projects. Cache
/// generations are announced through the active pub/sub backend where `announces`.
pub fn executor_deps(composition: &Composition, announces: bool) -> ExecutorDeps {
    let cache: Arc<dyn CacheBackend> = composition.datastores.cache_backend();
    let branding: Arc<dyn BrandingSource> = match composition.edition.module() {
        Some(module) => Arc::new(EnterpriseBranding(Arc::clone(module))),
        None => Arc::new(OneUptimeBranding),
    };
    let mail_service = Arc::new(crate::mail::mail_service(
        &composition.config,
        &composition.env,
        &composition.database,
        Some(Arc::clone(&cache)),
    ));
    let mut deps = ExecutorDeps::new(
        composition.datastores.postgres.clone(),
        composition.database.service(),
        cache,
    )
    .with_clickhouse(composition.datastores.clickhouse.clone())
    .with_branding(branding)
    .with_env(composition.env.clone())
    .with_billing_enabled(crate::billing_enabled(&composition.env))
    .with_mail_service(mail_service);
    if let Some(valkey) = &composition.datastores.cache {
        deps = deps.with_valkey(Arc::clone(valkey));
    }
    if announces {
        deps.with_pubsub(composition.datastores.pubsub_backend())
    } else {
        deps
    }
}

/// The jobs write the name the Enterprise module's branding gives the
/// product (`EnterpriseEdition.getProductBranding().productName`).
#[async_trait]
impl BrandingSource for EnterpriseBranding {
    async fn product_name(&self) -> Option<String> {
        self.current_branding().await?.product_name
    }
}

/// Runs `ServerAlerts:TellMasterAdmins` in-process under the lease when the
/// queue tier has stalled; returns an error if the job handler is missing so
/// the dead-man's-switch timestamp is not falsely stamped.
async fn run_standby_server_alerts(
    dictionary: &JobDictionary,
    lock: &dyn DistributedLock,
) -> Result<(), String> {
    let Some(handler) = dictionary.get_handler(SERVER_ALERTS_TELL_MASTER_ADMINS) else {
        return Err(format!(
            "{SERVER_ALERTS_TELL_MASTER_ADMINS} is not ported to Rust yet"
        ));
    };
    let lease = lock
        .acquire(SERVER_ALERTS_LEASE_KEY, SERVER_ALERTS_LEASE_TTL)
        .await
        .map_err(|err| format!("could not acquire standby lease: {err}"))?;
    let Some(lease) = lease else {
        return Ok(());
    };
    let ctx = WorkerJobContext::new(
        SERVER_ALERTS_TELL_MASTER_ADMINS,
        QueueName::Worker,
        json!({}),
        JobDeadline::with_timeout(SERVER_ALERTS_LEASE_TTL),
    );
    let outcome = handler.run(ctx).await.map_err(|err| err.to_string());
    if let Err(err) = lock.release(&lease).await {
        tracing::warn!(%err, "Could not release ServerAlerts:Standby lease");
    }
    outcome
}

/// Why the background jobs did not start, for the boot step, which is
/// tried again.
fn not_started(error: WorkerError) -> String {
    format!("the background jobs cannot start: {error}")
}

/// Works `runtime`'s queues and schedules in a task of its own until
/// `shutdown` resolves. How it ended is logged, and is the task's outcome.
pub fn drive<S>(
    runtime: Arc<WorkerRuntime>,
    settings: DriverSettings,
    shutdown: S,
) -> JoinHandle<Result<WorkerRunReport, WorkerError>>
where
    S: Future<Output = ()> + Send + 'static,
{
    tokio::spawn(async move {
        let outcome = runtime.run(settings, shutdown).await;
        log_how_they_stopped(&outcome);
        outcome
    })
}

/// Logs how the background jobs stopped: what they did, from numbers read
/// before the event, or why they could not go on. One function for every
/// `drive`, so each outcome is counted where the other is.
fn log_how_they_stopped(outcome: &Result<WorkerRunReport, WorkerError>) {
    match outcome {
        Ok(report) => {
            let (jobs_taken, runs_queued) = (report.jobs_taken, report.runs_queued);
            tracing::info!(jobs_taken, runs_queued, "the background jobs stopped");
        }
        Err(error) => tracing::error!(%error, "the background jobs stopped"),
    }
}

/// Resolves once the server has begun to shut down: the binary turns the
/// runtime's gate to `ShuttingDown` as it starts to drain.
pub async fn shutting_down(gate: StartupGate) {
    while gate.state() != GateState::ShuttingDown {
        tokio::time::sleep(SHUTDOWN_LOOK_EVERY).await;
    }
}

#[derive(Debug, Clone)]
struct ClickHouseMetricRowsWriter {
    clickhouse: ClickHouseClient,
}

#[async_trait]
impl MetricRowsWriter for ClickHouseMetricRowsWriter {
    async fn insert_rows(&self, rows: &[serde_json::Value]) -> Result<(), MetricWriteError> {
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

    async fn index_metrics(&self, _project_id: uuid::Uuid, _metrics: &[MetricDefinition]) {}
}

#[derive(Debug, Clone)]
struct DataObservabilityCheckExecutor {
    pool: PgPool,
    writer: ClickHouseMetricRowsWriter,
    server_products: ServerProducts,
}

#[async_trait]
impl DomainJobExecutor for DataObservabilityCheckExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        if ctx.deadline.has_passed() {
            return Ok(JobExecutionResult {
                records_processed: 0,
                summary: format!("{}: deadline passed", spec.name),
            });
        }
        let now = Utc::now();
        let retention = MonitorMetricRetention::shared();
        let count = match spec.name {
            "DataObservability:CheckBiRefreshes" => {
                check_all_bi_refreshes(&self.pool, &self.writer, retention, now)
                    .await
                    .map_err(|e| HandlerError::Failed(e.to_string()))?
            }
            "DataObservability:CheckDataProducts" => {
                check_all_products(&self.pool, &self.writer, retention, now)
                    .await
                    .map_err(|e| HandlerError::Failed(e.to_string()))?
            }
            "DataObservability:CheckPipelineSchedules" => {
                let off = self
                    .server_products
                    .off_product_of_server_work_table("DataPipeline")
                    .await
                    .is_some();
                check_all_pipelines(&self.pool, &self.writer, retention, off, now)
                    .await
                    .map_err(|e| HandlerError::Failed(e.to_string()))?
            }
            "DataObservability:CompareReconciliations" => {
                compare_all_reconciliations(&self.pool, &self.writer, retention, now)
                    .await
                    .map_err(|e| HandlerError::Failed(e.to_string()))?
            }
            _ => 0,
        };
        Ok(JobExecutionResult {
            records_processed: count,
            summary: format!("{}: processed {count} records", spec.name),
        })
    }
}

fn register_data_observability_executors(
    executors: &mut DomainExecutorRegistry,
    pool: PgPool,
    clickhouse: ClickHouseClient,
    server_products: ServerProducts,
) {
    let executor: Arc<dyn DomainJobExecutor> = Arc::new(DataObservabilityCheckExecutor {
        pool,
        writer: ClickHouseMetricRowsWriter { clickhouse },
        server_products,
    });
    for job in [
        "DataObservability:CheckBiRefreshes",
        "DataObservability:CheckDataProducts",
        "DataObservability:CheckPipelineSchedules",
        "DataObservability:CompareReconciliations",
    ] {
        executors.register_job(job, Arc::clone(&executor));
    }
}
