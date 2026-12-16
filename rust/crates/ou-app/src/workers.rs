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
use chrono::{DateTime, Utc};
use ou_base_api::{AuthResolver, PgAuthResolver};
use ou_cache::{CacheBackend, DistributedLock};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::monitor_metric_retention::MonitorMetricRetention;
use ou_db_pg::server_products::ServerProducts;
use ou_domain_incidents::escalation::TriggeredRecordKind;
use ou_domain_incidents::record_on_call::schedule_on_call_policies_for_record;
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
use ou_monitor::monitor_keys::{KeySecrets, MonitorKeyColumn, MonitorKeys, PresentedKey};
use ou_monitor::records::MonitorRecords;
use ou_monitor::telemetry_monitor::{
    register_probe_status_monitor_executor, register_server_monitor_executor,
    register_telemetry_monitor_evaluation, register_telemetry_monitor_executor,
    CheckServerOnlineStatusExecutor, IncomingEmailIngestJob, ProbeStatusMonitorEvaluator,
    ServerMonitorIngestJob, TelemetryMonitorEvaluator, TelemetryMonitorSweepExecutor,
};
use ou_runbook::{PgRunbookServerState, PgRunbookStore, RunbookJobExecutor, ServerSecurityConfig};
use ou_runtime::{GateState, StartupGate};
use ou_security::{CacheRateLimitStore, RateLimitStore};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, JobDictionary, WorkerJobContext, WorkerJobHandler};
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
    RecordOnCallPolicyStarter, ValkeyRunRecorder, WorkerConfig, WorkerError, WorkerRunReport,
    WorkerRuntime,
};
use ou_workflow::WorkflowJobExecutor;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use tokio::task::JoinHandle;
use uuid::Uuid;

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
    let mut evaluator = PgMonitorEvaluator::new(
        pool.clone(),
        Arc::new(CoreStatusWriter::new(core_state)),
        MonitorRecords::new(pool.clone(), composition.database.service(), env),
        Arc::clone(&lock),
    )
    .with_clickhouse(composition.datastores.clickhouse.clone())
    .with_cache(Arc::clone(&cache));
    if let Some(valkey) = &composition.datastores.cache {
        evaluator = evaluator.with_valkey(valkey.client().clone());
    }
    let telemetry_evaluator = Arc::new(TelemetryMonitorEvaluator::new(
        pool.clone(),
        composition.datastores.clickhouse.clone(),
        evaluator.clone(),
    ));
    let probe_status_evaluator = Arc::new(ProbeStatusMonitorEvaluator::new(
        pool.clone(),
        evaluator.clone(),
    ));
    let server_monitor_executor = Arc::new(CheckServerOnlineStatusExecutor::new(
        pool.clone(),
        evaluator.clone(),
    ));
    let incoming_email_online_executor = Arc::new(IncomingEmailOnlineStatusExecutor {
        pool: pool.clone(),
        evaluator: evaluator.clone(),
    });
    let network_device_stale_executor = Arc::new(NetworkDeviceStalePollsExecutor {
        pool: pool.clone(),
        evaluator: evaluator.clone(),
    });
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
    let server_monitor_job_concrete = Arc::new(ServerMonitorIngestJob::new(
        evaluator.clone(),
        monitor_keys.clone(),
    ));
    let server_monitor_job: Arc<dyn IngestJob> =
        Arc::clone(&server_monitor_job_concrete) as Arc<dyn IngestJob>;
    let incoming_email_job_concrete = Arc::new(IncomingEmailIngestJob::new(
        evaluator.clone(),
        monitor_keys.clone(),
    ));
    let incoming_email_job: Arc<dyn IngestJob> =
        Arc::clone(&incoming_email_job_concrete) as Arc<dyn IngestJob>;
    let check_heartbeat = CheckHeartbeat::new(
        pool.clone(),
        evaluator.clone(),
        Arc::clone(&cache),
        Arc::clone(&lock),
    )
    .with_known_keys(known_keys, key_secrets.clone());

    let workflow_engine = crate::workflow::engine(&composition.datastores, &composition.database);
    let workflow_executor = Arc::new(WorkflowJobExecutor::new(workflow_engine));

    let runbook_limits: Arc<dyn RateLimitStore> = Arc::new(CacheRateLimitStore::new(app_cache));
    let runbook_store = Arc::new(PgRunbookStore::new(pool.clone()).with_encryption_secrets(
        crate::keys::encryption_secret(&composition.env),
        composition.env.get_non_empty("ENCRYPTION_SECRET_PREVIOUS"),
    ));
    let runbook_signing_key = crate::keys::token_signing_key(&pool, env)
        .await
        .map_err(|err| format!("the background jobs cannot start: {err}"))?;
    let runbook_step_executor = crate::features::build_runbook_step_executor_for_composition(
        composition,
        &runbook_signing_key,
    );
    let pg_runbook = PgRunbookServerState::with_store(
        runbook_store,
        runbook_step_executor,
        ServerSecurityConfig::default(),
        Some(auth_resolver),
        Some(runbook_limits),
        "runbook:",
    );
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
    register_server_monitor_executor(&mut executors, server_monitor_executor);
    register_probe_status_monitor_executor(&mut executors, probe_status_evaluator);
    executors.register_job(
        "IncomingEmailMonitor:CheckOnlineStatus",
        incoming_email_online_executor,
    );
    executors.register_job(
        "NetworkDeviceMonitor:CheckStalePolls",
        network_device_stale_executor,
    );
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
    register_monitor_raw_ingest_consumers(
        &runtime,
        pool.clone(),
        evaluator,
        monitor_keys,
        key_secrets,
        server_monitor_job_concrete,
        incoming_email_job_concrete,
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
    .with_mail_service(mail_service)
    .with_on_call_policy_starter(Arc::new(DomainRecordOnCallPolicyStarter(
        composition.datastores.postgres.clone(),
    )));
    if let Some(valkey) = &composition.datastores.cache {
        deps = deps.with_valkey(Arc::clone(valkey));
    }
    if announces {
        deps.with_pubsub(composition.datastores.pubsub_backend())
    } else {
        deps
    }
}

/// Starts real on-call policy executions for `RecordCreatedFollowUp` jobs
/// (`Incident`, `Alert`, `IncidentEpisode`, `AlertEpisode`) via `ou-domain-incidents`
/// before `onCallPoliciesStartedAt` is stamped (#14413).
struct DomainRecordOnCallPolicyStarter(PgPool);

#[async_trait]
impl RecordOnCallPolicyStarter for DomainRecordOnCallPolicyStarter {
    async fn start_policies_for_record(
        &self,
        record_type: &str,
        project_id: Uuid,
        record_id: Uuid,
    ) -> Result<(), String> {
        let kind = match record_type {
            "Incident" => TriggeredRecordKind::Incident,
            "Alert" => TriggeredRecordKind::Alert,
            "IncidentEpisode" => TriggeredRecordKind::IncidentEpisode,
            "AlertEpisode" => TriggeredRecordKind::AlertEpisode,
            _ => return Ok(()),
        };
        schedule_on_call_policies_for_record(&self.0, kind, project_id, record_id)
            .await
            .map(|_| ())
            .map_err(|err| err.to_string())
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

// ============================================================================
// #14141 & #14020: Real ou-monitor sweep executors & raw monitor-ingest consumers
// ============================================================================

const MONITOR_SWEEP_BATCH: i64 = 500;
const INCOMING_EMAIL_STALE_CHECK_STAMP_SECS: i64 = 300;
const NETWORK_DEVICE_STALE_MULTIPLIER: i64 = 3;

/// Real `IncomingEmailMonitor:CheckOnlineStatus` sweep backed by [`PgMonitorEvaluator`]
/// (replacing the timestamp-only stub in `ou-workers`, `#14020`).
#[derive(Clone)]
struct IncomingEmailOnlineStatusExecutor {
    pool: PgPool,
    evaluator: PgMonitorEvaluator,
}

impl std::fmt::Debug for IncomingEmailOnlineStatusExecutor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IncomingEmailOnlineStatusExecutor")
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl DomainJobExecutor for IncomingEmailOnlineStatusExecutor {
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
        let rows = sqlx::query(
            r#"SELECT m."_id", m."projectId", m."monitorSteps",
                      m."incomingEmailMonitorRequest",
                      m."incomingEmailMonitorLastEmailReceivedAt",
                      m."incomingEmailMonitorHeartbeatCheckedAt",
                      m."createdAt"
               FROM "Monitor" m
               JOIN "Project" p ON p."_id" = m."projectId" AND p."deletedAt" IS NULL
               WHERE m."deletedAt" IS NULL
                 AND m."monitorType" = 'Incoming Email'
                 AND COALESCE(m."disableActiveMonitoring", FALSE) = FALSE
                 AND COALESCE(m."disableActiveMonitoringBecauseOfManualIncident", FALSE) = FALSE
                 AND COALESCE(m."disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", FALSE) = FALSE
                 AND COALESCE(p."isBlocked", FALSE) = FALSE
               ORDER BY m."incomingEmailMonitorHeartbeatCheckedAt" ASC NULLS FIRST
               LIMIT $1"#,
        )
        .bind(MONITOR_SWEEP_BATCH)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| HandlerError::Failed(e.to_string()))?;

        let mut evaluated = 0u64;
        for row in rows {
            if ctx.deadline.has_passed() {
                break;
            }
            let monitor_id: Uuid = row
                .try_get("_id")
                .map_err(|e| HandlerError::Failed(e.to_string()))?;
            let project_id: Uuid = row
                .try_get("projectId")
                .map_err(|e| HandlerError::Failed(e.to_string()))?;
            let steps: Option<Value> = row.try_get("monitorSteps").ok().flatten();
            let last_checked: Option<DateTime<Utc>> = row
                .try_get("incomingEmailMonitorHeartbeatCheckedAt")
                .ok()
                .flatten();

            let should_stamp = last_checked
                .is_none_or(|ts| (now - ts).num_seconds() >= INCOMING_EMAIL_STALE_CHECK_STAMP_SECS);
            if should_stamp {
                let _ = sqlx::query(
                    r#"UPDATE "Monitor"
                       SET "incomingEmailMonitorHeartbeatCheckedAt" = $2, "updatedAt" = NOW()
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(monitor_id)
                .bind(now)
                .execute(&self.pool)
                .await;
            }

            if !steps_check_on(steps.as_ref(), "Email Received At") {
                continue;
            }

            let stored_req: Option<Value> =
                row.try_get("incomingEmailMonitorRequest").ok().flatten();
            let last_email_at: Option<DateTime<Utc>> = row
                .try_get("incomingEmailMonitorLastEmailReceivedAt")
                .ok()
                .flatten();
            let created_at: DateTime<Utc> = row.try_get("createdAt").unwrap_or(now);

            let received_at = stored_req
                .as_ref()
                .and_then(|v| v.get("emailReceivedAt").and_then(Value::as_str))
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc))
                .or(last_email_at)
                .unwrap_or(created_at)
                .min(now);

            let mut request = stored_req
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({}));
            if let Some(obj) = request.as_object_mut() {
                obj.insert("monitorId".to_string(), json!(monitor_id.to_string()));
                obj.insert("projectId".to_string(), json!(project_id.to_string()));
                obj.insert(
                    "emailReceivedAt".to_string(),
                    json!(received_at.to_rfc3339()),
                );
                obj.insert("checkedAt".to_string(), json!(now.to_rfc3339()));
                obj.insert(
                    "onlyCheckForIncomingEmailReceivedAt".to_string(),
                    json!(true),
                );
            }
            if let Err(err) = self
                .evaluator
                .evaluate_incoming_email(&request, None, now)
                .await
            {
                tracing::warn!(%monitor_id, error = %err, "IncomingEmailMonitor:CheckOnlineStatus evaluation failed");
                continue;
            }
            evaluated = evaluated.saturating_add(1);
        }

        Ok(JobExecutionResult {
            records_processed: evaluated,
            summary: format!(
                "{}: evaluated {evaluated} incoming email monitor(s)",
                spec.name
            ),
        })
    }
}

/// Real `NetworkDeviceMonitor:CheckStalePolls` sweep backed by [`PgMonitorEvaluator`]
/// (marks overdue devices unreachable and evaluates attached `Network Device` monitors, `#14020`).
#[derive(Clone)]
struct NetworkDeviceStalePollsExecutor {
    pool: PgPool,
    evaluator: PgMonitorEvaluator,
}

impl std::fmt::Debug for NetworkDeviceStalePollsExecutor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetworkDeviceStalePollsExecutor")
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl DomainJobExecutor for NetworkDeviceStalePollsExecutor {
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
        let stale_devices = sqlx::query(
            r#"SELECT "_id", "projectId", "probeId", "name"
               FROM "NetworkDevice"
               WHERE "deletedAt" IS NULL
                 AND COALESCE("isArchived", FALSE) = FALSE
                 AND COALESCE("isPollingEnabled", TRUE) = TRUE
                 AND COALESCE("isReachable", TRUE) = TRUE
                 AND "lastPollReceivedAt" IS NOT NULL
                 AND "lastPollReceivedAt" < NOW() - make_interval(mins => (GREATEST(COALESCE("pollingIntervalInMinutes", 5), 1) * $1)::int)
               LIMIT $2"#,
        )
        .bind(NETWORK_DEVICE_STALE_MULTIPLIER)
        .bind(MONITOR_SWEEP_BATCH)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| HandlerError::Failed(e.to_string()))?;

        let mut processed = 0u64;
        for dev in stale_devices {
            if ctx.deadline.has_passed() {
                break;
            }
            let device_id: Uuid = dev
                .try_get("_id")
                .map_err(|e| HandlerError::Failed(e.to_string()))?;
            let project_id: Uuid = dev
                .try_get("projectId")
                .map_err(|e| HandlerError::Failed(e.to_string()))?;
            let probe_id: Option<Uuid> = dev.try_get("probeId").ok().flatten();

            let _ = sqlx::query(
                r#"UPDATE "NetworkDevice"
                   SET "isReachable" = FALSE,
                       "isSnmpReachable" = FALSE,
                       "updatedAt" = NOW(),
                       "version" = "version" + 1
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(device_id)
            .execute(&self.pool)
            .await;

            let mut ping_payload = json!({
                "isReachable": false,
                "isOnline": false,
                "packetLossPercent": 100.0,
                "failureCause": "No poll received within the stale threshold."
            });
            if let Some(obj) = ping_payload.as_object_mut() {
                obj.insert("monitoredAt".to_string(), json!(now.to_rfc3339()));
            }
            evaluate_network_device_monitors(
                &self.pool,
                &self.evaluator,
                project_id,
                device_id,
                probe_id,
                Some(&ping_payload),
                None,
                None,
                "No poll received within the stale threshold.",
                now,
            )
            .await;
            processed = processed.saturating_add(1);
        }

        Ok(JobExecutionResult {
            records_processed: processed,
            summary: format!(
                "{}: evaluated {processed} stale network device(s)",
                spec.name
            ),
        })
    }
}

/// Registers all 6 `ou-monitor`-backed raw ingest queue consumers under `QueueName::MonitorIngest`:
/// `server-monitor-ingest`, `incoming-email`, `probe-monitor-test`, `probe-snmp-trap`,
/// `probe-network-device-poll`, and `probe-network-device-poll-batch` (`#14020`).
fn register_monitor_raw_ingest_consumers(
    runtime: &WorkerRuntime,
    pool: PgPool,
    evaluator: PgMonitorEvaluator,
    monitor_keys: MonitorKeys,
    key_secrets: KeySecrets,
    server_monitor_job: Arc<ServerMonitorIngestJob>,
    incoming_email_job: Arc<IncomingEmailIngestJob>,
) {
    let dict = runtime.dictionary();
    let timeout_ms =
        u64::try_from(QueueName::MonitorIngest.policy().lock_duration.as_millis()).ok();

    let raw_server_handler: Arc<dyn WorkerJobHandler> = Arc::new(RawServerMonitorIngestConsumer {
        inner: server_monitor_job,
    });
    dict.register_handler("raw:server-monitor-ingest", timeout_ms, raw_server_handler);
    runtime.also_work_raw_queue(
        "server-monitor-ingest",
        QueueName::MonitorIngest,
        "raw:server-monitor-ingest",
    );

    let raw_email_handler: Arc<dyn WorkerJobHandler> = Arc::new(RawIncomingEmailConsumer {
        pool: pool.clone(),
        evaluator: evaluator.clone(),
        monitor_keys,
        key_secrets,
        fallback_job: incoming_email_job,
    });
    dict.register_handler("incoming-email", timeout_ms, raw_email_handler);
    runtime.also_work_raw_queue("incoming-email", QueueName::MonitorIngest, "incoming-email");

    let monitor_test_handler: Arc<dyn WorkerJobHandler> =
        Arc::new(ProbeMonitorTestConsumer { pool: pool.clone() });
    dict.register_handler("probe-monitor-test", timeout_ms, monitor_test_handler);
    runtime.also_work_raw_queue(
        "probe-monitor-test",
        QueueName::MonitorIngest,
        "probe-monitor-test",
    );

    let snmp_trap_handler: Arc<dyn WorkerJobHandler> = Arc::new(ProbeSnmpTrapConsumer {
        pool: pool.clone(),
        evaluator: evaluator.clone(),
    });
    dict.register_handler("probe-snmp-trap", timeout_ms, snmp_trap_handler);
    runtime.also_work_raw_queue(
        "probe-snmp-trap",
        QueueName::MonitorIngest,
        "probe-snmp-trap",
    );

    let device_poll_handler: Arc<dyn WorkerJobHandler> = Arc::new(ProbeNetworkDevicePollConsumer {
        pool: pool.clone(),
        evaluator: evaluator.clone(),
        is_batch: false,
    });
    dict.register_handler("probe-network-device-poll", timeout_ms, device_poll_handler);
    runtime.also_work_raw_queue(
        "probe-network-device-poll",
        QueueName::MonitorIngest,
        "probe-network-device-poll",
    );

    let device_poll_batch_handler: Arc<dyn WorkerJobHandler> =
        Arc::new(ProbeNetworkDevicePollConsumer {
            pool,
            evaluator,
            is_batch: true,
        });
    dict.register_handler(
        "probe-network-device-poll-batch",
        timeout_ms,
        device_poll_batch_handler,
    );
    runtime.also_work_raw_queue(
        "probe-network-device-poll-batch",
        QueueName::MonitorIngest,
        "probe-network-device-poll-batch",
    );
}

#[derive(Debug)]
struct RawServerMonitorIngestConsumer {
    inner: Arc<ServerMonitorIngestJob>,
}

#[async_trait]
impl WorkerJobHandler for RawServerMonitorIngestConsumer {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
        match self.inner.apply(data).await {
            Ok(_) | Err(ou_monitor::ingest_jobs::IngestError::Dropped(_)) => Ok(()),
            Err(ou_monitor::ingest_jobs::IngestError::Retry(err)) => Err(HandlerError::Failed(err)),
        }
    }
}

struct RawIncomingEmailConsumer {
    pool: PgPool,
    evaluator: PgMonitorEvaluator,
    monitor_keys: MonitorKeys,
    key_secrets: KeySecrets,
    fallback_job: Arc<IncomingEmailIngestJob>,
}

impl std::fmt::Debug for RawIncomingEmailConsumer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RawIncomingEmailConsumer")
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl WorkerJobHandler for RawIncomingEmailConsumer {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
        // If `secretKey` is already present, delegate directly to IncomingEmailIngestJob.
        if data
            .get("secretKey")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
        {
            return match self.fallback_job.apply(data).await {
                Ok(_) | Err(ou_monitor::ingest_jobs::IngestError::Dropped(_)) => Ok(()),
                Err(ou_monitor::ingest_jobs::IngestError::Retry(err)) => {
                    Err(HandlerError::Failed(err))
                }
            };
        }

        let Some(local_part) = data
            .get("localPart")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
        else {
            return Ok(());
        };
        let now = Utc::now();

        // 1. Custom local-part incoming email monitor (`LOWER("incomingEmailCustomLocalPart")`).
        let custom_monitor: Option<(Uuid, Uuid)> = sqlx::query_as(
            r#"SELECT "_id", "projectId"
               FROM "Monitor"
               WHERE LOWER("incomingEmailCustomLocalPart") = $1
                 AND "monitorType" = 'Incoming Email'
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(&local_part)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| HandlerError::Failed(e.to_string()))?;

        let resolved: Option<(Uuid, Uuid, Option<String>)> = if let Some((mid, pid)) =
            custom_monitor
        {
            Some((mid, pid, None))
        } else if let Some(secret_key) = local_part.strip_prefix("monitor-") {
            if let Some(found) = self
                .monitor_keys
                .find_monitor(
                    MonitorKeyColumn::IncomingEmail,
                    secret_key,
                    "Incoming Email",
                )
                .await
                .map_err(|e| HandlerError::Failed(e.to_string()))?
            {
                // Match Node: ignore `monitor-<key>` once the monitor switches to a custom local part.
                let has_custom: bool = sqlx::query_scalar(
                    r#"SELECT NULLIF(TRIM(COALESCE("incomingEmailCustomLocalPart", '')), '') IS NOT NULL
                       FROM "Monitor" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(found.monitor_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| HandlerError::Failed(e.to_string()))?
                .unwrap_or(false);
                if has_custom {
                    None
                } else {
                    Some((
                        found.monitor_id,
                        found.project_id,
                        Some(secret_key.to_string()),
                    ))
                }
            } else {
                None
            }
        } else {
            None
        };

        let Some((monitor_id, project_id, presented_secret)) = resolved else {
            return Ok(());
        };

        let received_at = data
            .get("receivedAt")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map_or(now, |dt| dt.with_timezone(&Utc));

        let payload = json!({
            "monitorId": monitor_id.to_string(),
            "projectId": project_id.to_string(),
            "emailFrom": data.get("emailFrom").and_then(Value::as_str).unwrap_or_default(),
            "emailTo": data.get("emailTo").and_then(Value::as_str).unwrap_or_default(),
            "emailSubject": data.get("emailSubject").and_then(Value::as_str).unwrap_or_default(),
            "emailBody": data.get("emailBody").and_then(Value::as_str).unwrap_or_default(),
            "emailReceivedAt": received_at.to_rfc3339(),
            "checkedAt": now.to_rfc3339(),
            "onlyCheckForIncomingEmailReceivedAt": false,
        });
        let presented = presented_secret.as_deref().map(|key| PresentedKey {
            column: MonitorKeyColumn::IncomingEmail,
            key,
            secrets: &self.key_secrets,
        });
        if let Err(err) = self
            .evaluator
            .evaluate_incoming_email(&payload, presented, now)
            .await
        {
            tracing::warn!(%monitor_id, error = %err, "raw incoming-email evaluation failed");
        }
        Ok(())
    }
}

#[derive(Debug)]
struct ProbeMonitorTestConsumer {
    pool: PgPool,
}

#[async_trait]
impl WorkerJobHandler for ProbeMonitorTestConsumer {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let body = ctx.payload.get("data").unwrap_or(&ctx.payload);
        let Some(probe_id) = body
            .get("probeId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            return Ok(());
        };
        let Some(test_id) = body
            .get("testId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            return Ok(());
        };
        let payload = body.get("payload").unwrap_or(body);
        let mut response = payload
            .get("probeMonitorResponse")
            .cloned()
            .unwrap_or_else(|| payload.clone());
        if let Some(obj) = response.as_object_mut() {
            obj.remove("probeKey");
            obj.entry("monitoredAt".to_string())
                .or_insert_with(|| json!(Utc::now().to_rfc3339()));
        }
        let step_id = response
            .get("monitorStepId")
            .and_then(Value::as_str)
            .unwrap_or("default")
            .to_string();
        let step_patch = json!({ step_id: response });

        sqlx::query(
            r#"UPDATE "MonitorTest"
               SET "monitorStepProbeResponse" = COALESCE("monitorStepProbeResponse", '{}'::jsonb) || $2::jsonb,
                   "isInQueue" = FALSE,
                   "testedAt" = NOW(),
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1
                 AND "probeId" = $3
                 AND "deletedAt" IS NULL"#,
        )
        .bind(test_id)
        .bind(&step_patch)
        .bind(probe_id)
        .execute(&self.pool)
        .await
        .map_err(|e| HandlerError::Failed(e.to_string()))?;
        Ok(())
    }
}

struct ProbeSnmpTrapConsumer {
    pool: PgPool,
    evaluator: PgMonitorEvaluator,
}

impl std::fmt::Debug for ProbeSnmpTrapConsumer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProbeSnmpTrapConsumer")
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl WorkerJobHandler for ProbeSnmpTrapConsumer {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let body = ctx.payload.get("data").unwrap_or(&ctx.payload);
        let Some(probe_id) = body
            .get("probeId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            return Ok(());
        };
        let Some(trap) = body.get("snmpTrap").filter(|v| v.is_object()) else {
            return Ok(());
        };
        let Some(source_ip) = trap
            .get("sourceIpAddress")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Ok(());
        };
        let context_name = trap
            .get("contextName")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let devices: Vec<(Uuid, Uuid)> = sqlx::query_as(
            r#"SELECT "_id", "projectId"
               FROM "NetworkDevice"
               WHERE "probeId" = $1
                 AND "hostname" = $2
                 AND "deletedAt" IS NULL
                 AND COALESCE("isArchived", FALSE) = FALSE
                 AND ($3::text IS NULL OR "snmpV3ContextName" IS NULL OR "snmpV3ContextName" = $3)"#,
        )
        .bind(probe_id)
        .bind(source_ip)
        .bind(context_name)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| HandlerError::Failed(e.to_string()))?;

        let now = Utc::now();
        for (device_id, project_id) in devices {
            evaluate_network_device_monitors(
                &self.pool,
                &self.evaluator,
                project_id,
                device_id,
                Some(probe_id),
                None,
                None,
                Some(trap),
                "",
                now,
            )
            .await;
        }
        Ok(())
    }
}

struct ProbeNetworkDevicePollConsumer {
    pool: PgPool,
    evaluator: PgMonitorEvaluator,
    is_batch: bool,
}

impl std::fmt::Debug for ProbeNetworkDevicePollConsumer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProbeNetworkDevicePollConsumer")
            .field("is_batch", &self.is_batch)
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl WorkerJobHandler for ProbeNetworkDevicePollConsumer {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let body = ctx.payload.get("data").unwrap_or(&ctx.payload);
        let Some(probe_id) = body
            .get("probeId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            return Ok(());
        };
        if self.is_batch {
            if let Some(items) = body.get("responses").and_then(Value::as_array) {
                for item in items {
                    self.process_one_poll(probe_id, item).await?;
                }
            }
            return Ok(());
        }
        let report = body.get("payload").unwrap_or(body);
        self.process_one_poll(probe_id, report).await
    }
}

impl ProbeNetworkDevicePollConsumer {
    async fn process_one_poll(&self, probe_id: Uuid, report: &Value) -> Result<(), HandlerError> {
        let Some(device_id) = report
            .get("networkDeviceId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            return Ok(());
        };
        let now = report
            .get("monitoredAt")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map_or_else(Utc::now, |dt| dt.with_timezone(&Utc));

        let is_online = report
            .get("isOnline")
            .and_then(Value::as_bool)
            .or_else(|| {
                report
                    .get("pingResponse")
                    .and_then(|p| p.get("isOnline").or_else(|| p.get("isReachable")))
                    .and_then(Value::as_bool)
            })
            .unwrap_or(false);

        let snmp = report.get("snmpResponse").filter(|v| v.is_object());
        let is_snmp_online = snmp.and_then(|s| s.get("isOnline").and_then(Value::as_bool));
        let sys_descr = snmp.and_then(|s| s.get("sysDescr").and_then(Value::as_str));
        let sys_name = snmp.and_then(|s| s.get("sysName").and_then(Value::as_str));
        let sys_object_id = snmp.and_then(|s| s.get("sysObjectId").and_then(Value::as_str));
        let sys_location = snmp.and_then(|s| s.get("sysLocation").and_then(Value::as_str));
        let sys_contact = snmp.and_then(|s| s.get("sysContact").and_then(Value::as_str));

        let interfaces = snmp.and_then(|s| s.get("interfaces").and_then(Value::as_array));
        let (iface_total, iface_up, iface_down) = match interfaces {
            Some(list) => {
                let total = i32::try_from(list.len()).unwrap_or(i32::MAX);
                let up = i32::try_from(
                    list.iter()
                        .filter(|i| {
                            i.get("isOperationallyUp")
                                .and_then(Value::as_bool)
                                .unwrap_or(false)
                        })
                        .count(),
                )
                .unwrap_or(i32::MAX);
                let down = total.saturating_sub(up);
                (Some(total), Some(up), Some(down))
            }
            None => (None, None, None),
        };

        let project_id: Option<Uuid> = sqlx::query_scalar(
            r#"UPDATE "NetworkDevice"
               SET "lastPolledAt" = $3,
                   "lastPollReceivedAt" = $3,
                   "isReachable" = $4,
                   "lastSeenAt" = CASE WHEN $4 THEN $3 ELSE "lastSeenAt" END,
                   "isSnmpReachable" = COALESCE($5, "isSnmpReachable"),
                   "lastSnmpSeenAt" = CASE WHEN COALESCE($5, FALSE) THEN $3 ELSE "lastSnmpSeenAt" END,
                   "sysDescr" = COALESCE($6, "sysDescr"),
                   "sysName" = COALESCE($7, "sysName"),
                   "sysObjectId" = COALESCE($8, "sysObjectId"),
                   "sysLocation" = COALESCE($9, "sysLocation"),
                   "sysContact" = COALESCE($10, "sysContact"),
                   "interfacesTotal" = COALESCE($11, "interfacesTotal"),
                   "interfacesUp" = COALESCE($12, "interfacesUp"),
                   "interfacesDown" = COALESCE($13, "interfacesDown"),
                   "lastWalkLog" = COALESCE($14, "lastWalkLog"),
                   "nextPollAt" = $3 + make_interval(mins => GREATEST(COALESCE("pollingIntervalInMinutes", 5), 1)::int),
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1
                 AND "probeId" = $2
                 AND "deletedAt" IS NULL
               RETURNING "projectId""#,
        )
        .bind(device_id)
        .bind(probe_id)
        .bind(now)
        .bind(is_online)
        .bind(is_snmp_online)
        .bind(sys_descr)
        .bind(sys_name)
        .bind(sys_object_id)
        .bind(sys_location)
        .bind(sys_contact)
        .bind(iface_total)
        .bind(iface_up)
        .bind(iface_down)
        .bind(snmp)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| HandlerError::Failed(e.to_string()))?;

        let Some(project_id) = project_id else {
            return Ok(());
        };

        if let Some(list) = interfaces {
            for iface in list {
                let Some(idx) = iface
                    .get("interfaceIndex")
                    .or_else(|| iface.get("index"))
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok())
                else {
                    continue;
                };
                let name = iface
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                let admin_up = iface
                    .get("isAdministrativelyUp")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let oper_up = iface
                    .get("isOperationallyUp")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let existing_id: Option<Uuid> = sqlx::query_scalar(
                    r#"SELECT "_id" FROM "NetworkInterface"
                       WHERE "networkDeviceId" = $1 AND "interfaceIndex" = $2 AND "deletedAt" IS NULL
                       LIMIT 1"#,
                )
                .bind(device_id)
                .bind(idx)
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| HandlerError::Failed(e.to_string()))?;

                if let Some(iid) = existing_id {
                    let _ = sqlx::query(
                        r#"UPDATE "NetworkInterface"
                           SET "name" = $2,
                               "isAdministrativelyUp" = $3,
                               "isOperationallyUp" = $4,
                               "lastSeenAt" = $5,
                               "updatedAt" = NOW(),
                               "version" = "version" + 1
                           WHERE "_id" = $1"#,
                    )
                    .bind(iid)
                    .bind(name)
                    .bind(admin_up)
                    .bind(oper_up)
                    .bind(now)
                    .execute(&self.pool)
                    .await;
                } else {
                    let _ = sqlx::query(
                        r#"INSERT INTO "NetworkInterface" (
                               "_id", "projectId", "networkDeviceId", "interfaceIndex", "name",
                               "isAdministrativelyUp", "isOperationallyUp", "isMonitored", "lastSeenAt",
                               "version", "createdAt", "updatedAt"
                           ) VALUES ($1, $2, $3, $4, $5, $6, $7, TRUE, $8, 1, NOW(), NOW())"#,
                    )
                    .bind(Uuid::new_v4())
                    .bind(project_id)
                    .bind(device_id)
                    .bind(idx)
                    .bind(name)
                    .bind(admin_up)
                    .bind(oper_up)
                    .bind(now)
                    .execute(&self.pool)
                    .await;
                }
            }
        }

        // Normalize probe's `pingResponse` field names (`isOnline` -> `isReachable`,
        // `avgRttMs` -> `avgRoundTripTimeInMs`) so `ou-monitor`'s `judge_network_device_filter`
        // evaluates criteria accurately (#14020).
        let normalized_ping = report
            .get("pingResponse")
            .and_then(Value::as_object)
            .map(|p| {
                let mut m = p.clone();
                if !m.contains_key("isReachable") {
                    if let Some(v) = m.get("isOnline").cloned() {
                        m.insert("isReachable".to_string(), v);
                    }
                }
                if !m.contains_key("avgRoundTripTimeInMs") {
                    if let Some(v) = m.get("avgRttMs").cloned() {
                        m.insert("avgRoundTripTimeInMs".to_string(), v);
                    }
                }
                Value::Object(m)
            });
        let failure_cause = report
            .get("pingResponse")
            .and_then(|p| p.get("failureCause").and_then(Value::as_str))
            .unwrap_or_default();

        evaluate_network_device_monitors(
            &self.pool,
            &self.evaluator,
            project_id,
            device_id,
            Some(probe_id),
            normalized_ping.as_ref(),
            snmp,
            None,
            failure_cause,
            now,
        )
        .await;
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
async fn evaluate_network_device_monitors(
    pool: &PgPool,
    evaluator: &PgMonitorEvaluator,
    project_id: Uuid,
    device_id: Uuid,
    probe_id: Option<Uuid>,
    ping_response: Option<&Value>,
    snmp_response: Option<&Value>,
    snmp_trap_response: Option<&Value>,
    failure_cause: &str,
    now: DateTime<Utc>,
) {
    let device_id_str = device_id.to_string();
    let monitors = match sqlx::query(
        r#"SELECT "_id", "monitorSteps"
           FROM "Monitor"
           WHERE "projectId" = $1
             AND "monitorType" = 'Network Device'
             AND "deletedAt" IS NULL
             AND COALESCE("disableActiveMonitoring", FALSE) = FALSE
             AND COALESCE("disableActiveMonitoringBecauseOfManualIncident", FALSE) = FALSE
             AND COALESCE("disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", FALSE) = FALSE"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(%project_id, %device_id, error = %err, "failed to load Network Device monitors");
            return;
        }
    };

    for row in monitors {
        let Ok(monitor_id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let steps: Option<Value> = row.try_get("monitorSteps").ok().flatten();
        let matching_steps = network_device_step_ids_for_device(steps.as_ref(), &device_id_str);
        for step_id in matching_steps {
            let mut resp = json!({
                "projectId": project_id.to_string(),
                "monitorId": monitor_id.to_string(),
                "monitorStepId": step_id,
                "failureCause": failure_cause,
                "monitoredAt": now.to_rfc3339(),
                "ingestedAt": now.to_rfc3339(),
            });
            if let Some(obj) = resp.as_object_mut() {
                if let Some(pid) = probe_id {
                    obj.insert("probeId".to_string(), json!(pid.to_string()));
                }
                if let Some(ping) = ping_response {
                    obj.insert("pingResponse".to_string(), ping.clone());
                }
                if let Some(snmp) = snmp_response {
                    obj.insert("snmpResponse".to_string(), snmp.clone());
                }
                if let Some(trap) = snmp_trap_response {
                    obj.insert("snmpTrapResponse".to_string(), trap.clone());
                }
            }
            if let Err(err) = evaluator.evaluate_network_device(&resp, now).await {
                tracing::warn!(%monitor_id, %device_id, error = %err, "network device monitor evaluation failed");
            }
        }
    }
}

fn monitor_step_list(steps: Option<&Value>) -> Vec<&Value> {
    let Some(root) = steps else {
        return Vec::new();
    };
    let arr = root
        .get("value")
        .and_then(|v| v.get("monitorStepsInstanceArray"))
        .or_else(|| root.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array);
    arr.map(|a| a.iter().collect()).unwrap_or_default()
}

fn steps_check_on(steps: Option<&Value>, target_check_on: &str) -> bool {
    for step in monitor_step_list(steps) {
        let step_val = step.get("value").unwrap_or(step);
        let criteria = step_val
            .get("monitorCriteria")
            .and_then(|c| c.get("value").or(Some(c)))
            .and_then(|c| c.get("monitorCriteriaInstanceArray"))
            .and_then(Value::as_array);
        let Some(criteria_list) = criteria else {
            continue;
        };
        for inst in criteria_list {
            let inst_val = inst.get("value").unwrap_or(inst);
            if let Some(filters) = inst_val.get("filters").and_then(Value::as_array) {
                for filter in filters {
                    if filter.get("checkOn").and_then(Value::as_str) == Some(target_check_on) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn network_device_step_ids_for_device(steps: Option<&Value>, device_id: &str) -> Vec<String> {
    let mut ids = Vec::new();
    for step in monitor_step_list(steps) {
        let step_val = step.get("value").unwrap_or(step);
        let step_device = step_val
            .get("networkDeviceMonitor")
            .and_then(|n| n.get("networkDeviceId"))
            .and_then(|v| {
                v.as_str()
                    .or_else(|| v.get("value").and_then(Value::as_str))
                    .or_else(|| v.get("_id").and_then(Value::as_str))
            });
        if step_device.is_some_and(|d| d.eq_ignore_ascii_case(device_id)) {
            if let Some(sid) = step_val.get("id").and_then(Value::as_str) {
                ids.push(sid.to_string());
            }
        }
    }
    ids
}
