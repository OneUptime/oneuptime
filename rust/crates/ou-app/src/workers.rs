//! The background jobs (`ou_workers`): Node's queue workers and cron jobs,
//! on Node's queues and schedules in PostgreSQL (#14114), as the Node app's
//! Workers feature set runs them on BullMQ.
//!
//! They start once the boot's steps are done, with the executors of the 351
//! core jobs but those `ou_workers::not_ported` says are not run (which are
//! neither scheduled nor taken, and are named in the start-up log and
//! `/api/runtime-info`), all 5 background queue consumers (`MarketingEvent`, `AuditLogWrite`,
//! `RecordCreatedFollowUp`, `AIInvestigation`, `Telemetry`),
//! `ou-monitor`'s `MonitorIngest` / `TelemetryMonitorEvaluation` consumers and
//! `IncomingRequestMonitor:CheckHeartbeat` sweep, `Workflow` / `Runbook` job
//! executors, Enterprise worker jobs (when running Enterprise), and the local
//! `ServerAlerts:Standby` 1-minute failover timer.
//!
//! Scheduled run history is recorded in Valkey (`ValkeyRunRecorder`) in HA mode
//! so OneUptime Health reads one history across replicas, or in PostgreSQL
//! (`PgRunRecorder`, `ou_scheduled_job_runs`) in single-node zero-Valkey mode
//! so run history survives restarts and remains readable by OneUptime Health.
//! They are worked until the server begins to shut down (the binary turns the
//! runtime's gate to `ShuttingDown`); then no job is taken, and the running
//! ones are drained for as long as the process lives.

use ou_runtime::faults::{caught, essential};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use ou_admin::scheduled_jobs::ScheduledJobsSource;
use ou_ai::code_fix::code_host_run_reply::CodeHostRunOutcomeSweep;
use ou_ai::code_fix::fix_production::verifier::VERIFY_FIXES_IN_PRODUCTION_JOB_NAME;
use ou_ai::code_fix::github_run_outcome_sweep::{self, GitHubRunOutcomeSweep};
use ou_ai::code_fix::pull_request_opener::CodeHosts;
use ou_ai::code_fix::pull_request_sync::SYNC_PULL_REQUEST_STATES_JOB_NAME;
use ou_ai::llm_connections::chat_import::{ChatSpanImporter, OtlpChatImporter};
use ou_ai::llm_connections::read::{LLM_CONNECTION_PULL_DUE_JOB, LLM_CONNECTION_PULL_JOB};
use ou_ai::{ProjectLlm, QueuedRunServices};
use ou_base_api::{AuthResolver, PgAuthResolver};
use ou_cache::{CacheBackend, DistributedLock};
use ou_config::EnvSource;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::monitor_metric_retention::MonitorMetricRetention;
use ou_db_pg::on_call_run_feed::{OnCallRunFeedNews, OnCallRunFeedRelay};
use ou_db_pg::server_products::ServerProducts;
use ou_domain_incidents::escalation::TriggeredRecordKind;
use ou_domain_incidents::paging_feed::PagingFeed;
use ou_domain_incidents::policy_runs::jobs::undelivered_levels;
use ou_domain_incidents::policy_runs::run_message::RunMessageConfig;
use ou_domain_incidents::postmortem_drafts::PostmortemDrafter;
use ou_domain_incidents::record_on_call::schedule_on_call_policies_for_record;
use ou_domain_platform::data_observability::bi_refresh_check::check_all_bi_refreshes;
use ou_domain_platform::data_observability::metric_rows::{
    ClickHouseMetricRowsWriter, MetricCatalog,
};
use ou_domain_platform::data_observability::pipeline_schedule_check::check_all_pipelines;
use ou_domain_platform::data_observability::product_check::check_all_products;
use ou_domain_platform::data_observability::reconciliation_compare::compare_all_reconciliations;
use ou_domain_platform::security_case_pull_request_follower::{
    SecurityCasePullRequestFollower, FOLLOW_LINKED_PULL_REQUESTS_JOB,
};
use ou_domain_platform::security_case_step_checks::{
    SecurityCaseStepCheckExecutor, CHECK_RESPONSE_STEPS_JOB, CHECK_RESPONSE_STEPS_NOW_JOB,
};
use ou_frontend_host::spa::ProductBrandingProvider;
use ou_model_hooks::record_entries::RecordFeeds;
use ou_model_hooks::DashboardUrl;
use ou_monitor::edge::KnownKeys;
use ou_monitor::evaluator::{CoreStatusWriter, PgMonitorEvaluator};
use ou_monitor::incoming_email_sweep::IncomingEmailOnlineStatusExecutor;
use ou_monitor::incoming_jobs::{
    CheckHeartbeat, IncomingRequestJob, IncomingRequestPendingJob, MonitorIngestQueueSink,
    MonitorSweepEvaluationJob, PgMonitorIngestQueueSink,
};
use ou_monitor::incoming_request_stores::{
    max_requests_per_job_from_env, monitor_sweep_inline_only,
};
use ou_monitor::incoming_secrets::SecretGate;
use ou_monitor::ingest_jobs::{IngestJob, ProbeCheckJob};
use ou_monitor::monitor_keys::{KeySecrets, MonitorKeys};
use ou_monitor::probe_behind::{register_probe_behind_executor, ProbeBehindExecutor};
use ou_monitor::receiving_coverage::ReceivingCoverage;
use ou_monitor::records::MonitorRecords;
use ou_monitor::telemetry_monitor::{
    register_probe_status_monitor_executor, register_server_monitor_executor,
    register_telemetry_monitor_evaluation, register_telemetry_monitor_executor,
    CheckServerOnlineStatusExecutor, IncomingEmailIngestJob, ProbeStatusMonitorEvaluator,
    ServerMonitorIngestJob, TelemetryMonitorEvaluator, TelemetryMonitorSweepExecutor,
};
use ou_runbook::{PgRunbookServerState, PgRunbookStore, RunbookJobExecutor, ServerSecurityConfig};
use ou_runtime::StartupGate;
use ou_security::{CacheRateLimitStore, RateLimitStore};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, JobDictionary, WorkerJobContext};
use ou_workers::execution::{JobDeadline, PgCronLeaseStore, ScheduledJobRunRecorder};
use ou_workers::owner_dispatch::{
    all_owner_notification_jobs, OwnerNotificationDispatcher, OwnerProductGate, PgOwnerProbeRunner,
};
use ou_workers::queues::QueueName;
use ou_workers::scheduled_job_records::{PgRegisteredJobRecords, RegisteredJobRecords};
use ou_workers::{
    register_executors, register_queue_consumers, BrandingSource, CacheServerAlertsCheckStore,
    DriverSettings, ExecutorDeps, OneUptimeBranding, PgProcessRegistry, PgQueueBackend,
    PgRunRecorder, RecordOnCallPolicyStarter, ValkeyRunRecorder, WorkerConfig, WorkerError,
    WorkerQueueBackend, WorkerRunReport, WorkerRuntime,
};
use ou_workflow::WorkflowJobExecutor;
use serde_json::json;
use sqlx::PgPool;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::datastores::Datastores;
use crate::enterprise::EnterpriseBranding;
use crate::features::Composition;
use crate::{auth, core_domain, health};

mod ai_executors;
mod monitor_and_video;

use ai_executors::{
    fix_production_verifier, pull_request_sync, AiRunQueueExecutor, GitHubRunOutcomesExecutor,
    RevokeMintedTokensExecutor, SyncPullRequestStatesExecutor, VerifyFixesInProductionExecutor,
    AI_RUN_QUEUE_JOBS,
};
pub use ai_executors::{
    register_live_ai_investigation_consumer, AiInsightScanExecutor, LlmConnectionReadsExecutor,
    AI_INSIGHT_SCAN_JOB_NAME,
};
pub use monitor_and_video::requeue_waiting_workflows_on_boot;
use monitor_and_video::{
    register_monitor_raw_ingest_consumers, register_wave4_executors, MonitorRawIngestConsumers,
    NetworkDeviceStalePollsExecutor,
};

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
/// the core executors but those of the jobs `ou_workers::not_ported` says are
/// not run, all 5 background queue consumers, `ou-monitor`'s
/// `MonitorIngest` / `TelemetryMonitorEvaluation` consumers and
/// `IncomingRequestMonitor:CheckHeartbeat`, `Workflow` / `Runbook` executors,
/// `ValkeyRunRecorder` (or `PgRunRecorder` in single-node mode), the
/// local `ServerAlerts:Standby` timer, the boot gate, and the driver.
/// The Profiler's reads the insight scan finds slow code with (`ou_analytics_api::reads`), over
/// the server's ClickHouse, telling callers apart as the API does: the scan reads as OneUptime.
fn insight_scan_telemetry(
    composition: &Composition,
    resolver: Arc<dyn AuthResolver>,
) -> Arc<dyn ou_ai::code_task::telemetry::TelemetryReads> {
    let pool = composition.datastores.postgres.clone();
    let scopes = ou_analytics_api::read_scope::PgResourceScopeStore::new(pool.clone());
    let callers = ou_analytics_api::caller::AuthenticatedCallers::new(resolver, Arc::new(scopes));
    let state = ou_analytics_api::AnalyticsApiState::new(
        composition.datastores.clickhouse.clone(),
        Arc::new(callers),
    )
    .with_pg_pool(pool)
    .with_encryption_secret(crate::keys::encryption_secret(&composition.env))
    .with_previous_encryption_secret(composition.env.previous_encryption_secret());
    Arc::new(crate::code_task_telemetry::AnalyticsTelemetryReads::new(
        Arc::new(state),
    ))
}

struct MonitorStack {
    evaluator: PgMonitorEvaluator,
    telemetry_evaluator: Arc<TelemetryMonitorEvaluator>,
    probe_status_evaluator: Arc<ProbeStatusMonitorEvaluator>,
    server_monitor_executor: Arc<CheckServerOnlineStatusExecutor>,
    incoming_email_online_executor: Arc<IncomingEmailOnlineStatusExecutor>,
    network_device_stale_executor: Arc<NetworkDeviceStalePollsExecutor>,
    key_secrets: KeySecrets,
    monitor_keys: MonitorKeys,
    probe_check_job: Arc<dyn IngestJob>,
    incoming_request_job: Arc<dyn IngestJob>,
    incoming_request_pending_job: Arc<dyn IngestJob>,
    monitor_sweep_evaluation_job: Arc<dyn IngestJob>,
    server_monitor_job_concrete: Arc<ServerMonitorIngestJob>,
    server_monitor_job: Arc<dyn IngestJob>,
    incoming_email_job_concrete: Arc<IncomingEmailIngestJob>,
    incoming_email_job: Arc<dyn IngestJob>,
    check_heartbeat: CheckHeartbeat,
}

struct MonitorStackInputs<'a> {
    composition: &'a Composition,
    pool: &'a PgPool,
    env: &'a EnvSource,
    auth_resolver: Arc<dyn AuthResolver>,
    app_cache: Arc<crate::datastores::AppCache>,
    cache: Arc<dyn CacheBackend>,
    lock: Arc<dyn DistributedLock>,
    max_requests_per_job: usize,
    sweep_inline_only: bool,
}

async fn build_monitor_stack(inputs: MonitorStackInputs<'_>) -> MonitorStack {
    let MonitorStackInputs {
        composition,
        pool,
        env,
        auth_resolver,
        app_cache,
        cache,
        lock,
        max_requests_per_job,
        sweep_inline_only,
    } = inputs;
    let core_state = core_domain::state(
        &composition.config,
        env,
        &composition.datastores,
        &composition.database,
        &composition.edition,
        auth_resolver,
        app_cache,
    );
    let db_config = composition.database.config();
    let key_secrets = KeySecrets::new(
        db_config.encryption_secret,
        db_config.previous_encryption_secret,
    );
    let mut evaluator = PgMonitorEvaluator::new(
        pool.clone(),
        Arc::new(CoreStatusWriter::new(core_state)),
        MonitorRecords::new(pool.clone(), composition.database.service(), env)
            .with_run_feed(composition.database.on_call_run_feed()),
        Arc::clone(&lock),
    )
    .with_clickhouse(composition.datastores.clickhouse.clone())
    .with_cache(Arc::clone(&cache))
    .with_last_log_fence(ou_monitor::monitor_log::ProbeLastLogWriteFence::new(
        Arc::clone(&cache),
        composition.datastores.atomic_cache(),
        ou_monitor::monitor_log::last_log_persist_interval(env),
    ))
    .with_secret_values_hidden(key_secrets.clone());
    if let Some(emitter) = db_config.realtime_emitter.clone() {
        evaluator = evaluator.with_realtime_emitter(emitter);
    }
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
    let incoming_email_online_executor = Arc::new(IncomingEmailOnlineStatusExecutor::new(
        pool.clone(),
        evaluator.clone(),
    ));
    let network_device_stale_executor = Arc::new(NetworkDeviceStalePollsExecutor {
        pool: pool.clone(),
        evaluator: evaluator.clone(),
        receiving_coverage: ReceivingCoverage::new(pool.clone()),
        cache: Some(Arc::clone(&cache)),
    });
    let known_keys = KnownKeys::new(Arc::clone(&cache));
    let monitor_keys = MonitorKeys::new(pool.clone(), key_secrets.clone());
    let ir_stores = composition.incoming_request_stores().await;
    let monitor_ingest_sink: Arc<dyn MonitorIngestQueueSink> =
        Arc::new(PgMonitorIngestQueueSink::new(pool.clone()));
    let probe_check_job: Arc<dyn IngestJob> = Arc::new(ProbeCheckJob::new(evaluator.clone()));
    let incoming_request_job_concrete = IncomingRequestJob::new(
        evaluator.clone(),
        monitor_keys.clone(),
        SecretGate::new(pool.clone(), key_secrets.clone(), Some(Arc::clone(&lock))),
    )
    .with_known_keys(known_keys.clone())
    .with_received_at_store(ir_stores.received_at.clone())
    .with_latest_payload_store(ir_stores.latest_payload.clone());
    let incoming_request_job: Arc<dyn IngestJob> = Arc::new(incoming_request_job_concrete.clone());
    let incoming_request_pending_job: Arc<dyn IngestJob> = Arc::new(
        IncomingRequestPendingJob::new(
            pool.clone(),
            incoming_request_job_concrete,
            ir_stores.pending.clone(),
            Arc::clone(&monitor_ingest_sink),
        )
        .with_max_requests_per_job(max_requests_per_job),
    );
    let monitor_sweep_evaluation_job: Arc<dyn IngestJob> = Arc::new(
        MonitorSweepEvaluationJob::new(evaluator.clone())
            .with_probe_status(Arc::clone(&probe_status_evaluator)),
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
    let check_heartbeat = CheckHeartbeat::new(pool.clone(), evaluator.clone(), cache, lock)
        .with_known_keys(known_keys, key_secrets.clone())
        .with_received_at_store(ir_stores.received_at)
        .with_sweep_queue(monitor_ingest_sink)
        .with_inline_only(sweep_inline_only);

    MonitorStack {
        evaluator,
        telemetry_evaluator,
        probe_status_evaluator,
        server_monitor_executor,
        incoming_email_online_executor,
        network_device_stale_executor,
        key_secrets,
        monitor_keys,
        probe_check_job,
        incoming_request_job,
        incoming_request_pending_job,
        monitor_sweep_evaluation_job,
        server_monitor_job_concrete,
        server_monitor_job,
        incoming_email_job_concrete,
        incoming_email_job,
        check_heartbeat,
    }
}

struct CoreSecurityExecutorsInput<'a> {
    composition: &'a Composition,
    pool: &'a PgPool,
    env: &'a EnvSource,
    deps: &'a ExecutorDeps,
    ai_service: &'a Arc<ou_ai::AiService>,
    jobs_code_tasks: &'a Arc<ou_ai::code_task::CodeTaskApiState>,
}

fn register_core_and_security_executors(
    executors: &mut DomainExecutorRegistry,
    input: CoreSecurityExecutorsInput<'_>,
) {
    let CoreSecurityExecutorsInput {
        composition,
        pool,
        env,
        deps,
        ai_service,
        jobs_code_tasks,
    } = input;
    register_executors(executors, deps);
    ou_domain_incidents::register_executors(executors, deps);
    ou_domain_core::register_executors(executors, deps);
    crate::custom_domain_certificates::register_executors(
        executors,
        deps,
        composition.datastores.atomic_cache(),
    );
    ou_telemetry_jobs::register_executors(executors, deps);
    ou_domain_platform::register_executors_with_ai(
        executors,
        deps,
        Some(Arc::clone(ai_service) as Arc<dyn ProjectLlm>),
    );
    ou_domain_platform::data_observability::store_scanner::register_watched_table_jobs(
        executors,
        deps,
        crate::data_observability_desk::watched_table_billing(env, &composition.database),
    );
    ou_domain_security::register_executors(executors, deps);
    ou_domain_platform::data_security::ai::executor::register_executors_with_code_tasks(
        executors,
        deps,
        Arc::clone(ai_service) as Arc<dyn ProjectLlm>,
        Some(Arc::clone(jobs_code_tasks)),
    );
    let worker_realtime = composition.database.emitters().realtime;
    let step_check_executor: Arc<dyn DomainJobExecutor> = Arc::new(
        SecurityCaseStepCheckExecutor::new(deps.clone())
            .with_realtime(Arc::clone(&worker_realtime)),
    );
    executors.register_job(CHECK_RESPONSE_STEPS_JOB, Arc::clone(&step_check_executor));
    executors.register_job(CHECK_RESPONSE_STEPS_NOW_JOB, step_check_executor);
    executors.register_job(
        FOLLOW_LINKED_PULL_REQUESTS_JOB,
        Arc::new(
            SecurityCasePullRequestFollower::new(
                pool.clone(),
                Arc::new(crate::database::linked_pull_request_reader(
                    env,
                    &composition.database.service(),
                )),
            )
            .with_deploys(Arc::new(crate::database::linked_fix_deploys(
                env,
                &composition.database.service(),
                &composition.datastores,
            )))
            .with_service(composition.database.service())
            .with_realtime(Arc::clone(&worker_realtime))
            .with_data_security_linked_fixes(Arc::new(
                crate::database::data_security_linked_fixes(
                    env,
                    &composition.database.service(),
                    &composition.datastores,
                    &worker_realtime,
                    &composition.config.base_url(),
                ),
            )),
        ),
    );
    let transcripts_of_calls = crate::call_transcripts::call_transcripts(
        pool,
        &composition.database.service(),
        env,
        Arc::clone(ai_service),
        Arc::new(composition.database.workspace_messaging()),
    );
    composition
        .database
        .set_call_transcripts(transcripts_of_calls.clone());
    register_wave4_executors(executors, pool.clone(), env.clone(), transcripts_of_calls);
}

struct AiCodeExecutorsInput<'a> {
    composition: &'a Composition,
    pool: &'a PgPool,
    env: &'a EnvSource,
    cache: &'a Arc<dyn CacheBackend>,
    deps: &'a ExecutorDeps,
    server_products: &'a ServerProducts,
    runbook_signing_key: &'a ou_auth::crypto_tokens::TokenSigningKey,
    ai_service: &'a Arc<ou_ai::AiService>,
    insight_scan_reads: &'a Arc<dyn ou_ai::code_task::telemetry::TelemetryReads>,
    jobs_code_tasks: &'a Arc<ou_ai::code_task::CodeTaskApiState>,
    external_mcp: &'a ou_ai::external_mcp::toolkit::ExternalMcpAccess,
}

async fn register_ai_and_code_executors(
    executors: &mut DomainExecutorRegistry,
    input: AiCodeExecutorsInput<'_>,
) {
    let AiCodeExecutorsInput {
        composition,
        pool,
        env,
        cache,
        deps,
        server_products,
        runbook_signing_key,
        ai_service,
        insight_scan_reads,
        jobs_code_tasks,
        external_mcp,
    } = input;
    crate::remediation_jobs::register_executors(
        executors,
        deps,
        server_products.clone(),
        format!("{}/dashboard", composition.config.base_url()),
        external_mcp.clone(),
        Arc::clone(jobs_code_tasks),
    );
    let run_queue: Arc<dyn DomainJobExecutor> = Arc::new(AiRunQueueExecutor {
        pool: pool.clone(),
        project_llm: Arc::clone(ai_service) as Arc<dyn ProjectLlm>,
        server_products: server_products.clone(),
        drafter: Arc::new(
            PostmortemDrafter::new(
                pool.clone(),
                composition.database.service(),
                Arc::clone(ai_service) as Arc<dyn ProjectLlm>,
                crate::keys::encryption_secret(env),
            )
            .with_feeds(RecordFeeds::new(
                DashboardUrl::from_env(env),
                Arc::clone(&deps.workspace_messaging),
            )),
        ),
        is_drafting: Arc::default(),
    });
    for job in AI_RUN_QUEUE_JOBS {
        executors.register_job(job, Arc::clone(&run_queue));
    }
    executors.register_job(
        AI_INSIGHT_SCAN_JOB_NAME,
        Arc::new(AiInsightScanExecutor {
            scanner: ou_ai::insight_scan::InsightScanner::new(
                pool.clone(),
                Some(composition.datastores.clickhouse.clone()),
                server_products.clone(),
                Some(Arc::clone(cache)),
            )
            .with_project_llm(Arc::clone(ai_service) as Arc<dyn ProjectLlm>)
            .with_telemetry_reads(Arc::clone(insight_scan_reads))
            .with_code_fixes(Arc::clone(jobs_code_tasks))
            .with_look_claims(composition.datastores.atomic_cache()),
        }),
    );
    executors.register_job(
        SYNC_PULL_REQUEST_STATES_JOB_NAME,
        Arc::new(SyncPullRequestStatesExecutor {
            sync: pull_request_sync(composition, Arc::clone(ai_service)),
        }),
    );
    let mut egress_warnings = Vec::new();
    let block_private =
        crate::features::code_hosts_block_private_addresses(env, &mut egress_warnings);
    for warning in &egress_warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    let chat_importer: Option<Arc<dyn ChatSpanImporter>> = match composition.otlp_service() {
        Some(otlp) => Some(Arc::new(OtlpChatImporter::shared(otlp))),
        None => {
            match crate::ingest::build_chat_import_otlp_service(composition, runbook_signing_key) {
                Ok(otlp) => Some(Arc::new(OtlpChatImporter::draining(
                    otlp,
                    composition.datastores.clickhouse.clone(),
                ))),
                Err(error) => {
                    tracing::warn!(
                    "AI connections: company AI tools' conversations cannot be imported here: {error}"
                );
                    None
                }
            }
        }
    };
    let llm_reads: Arc<dyn DomainJobExecutor> = Arc::new(LlmConnectionReadsExecutor {
        pool: pool.clone(),
        service: composition.database.service(),
        clickhouse: composition.datastores.clickhouse.clone(),
        valkey: composition.datastores.cache.clone(),
        transport: ou_ai::llm_connections::guarded_transport(block_private, &env.app_version()),
        chat_importer,
        telemetry_ingestion_disabled: crate::ingest::telemetry_ingestion_disabled(env),
    });
    executors.register_job(LLM_CONNECTION_PULL_DUE_JOB, Arc::clone(&llm_reads));
    executors.register_job(LLM_CONNECTION_PULL_JOB, llm_reads);
    let code_hosts = CodeHosts::guarded(composition.database.service(), block_private);
    executors.register_job(
        VERIFY_FIXES_IN_PRODUCTION_JOB_NAME,
        Arc::new(VerifyFixesInProductionExecutor {
            verifier: fix_production_verifier(
                composition,
                code_hosts.clone(),
                Arc::clone(insight_scan_reads),
            )
            .with_round_two(
                Arc::clone(jobs_code_tasks),
                Arc::clone(ai_service) as Arc<dyn ProjectLlm>,
            ),
        }),
    );
    crate::production_reviews::register_executors(
        executors,
        deps,
        crate::production_reviews::ReviewJobs {
            env,
            datastores: &composition.datastores,
            database: &composition.database,
            llm: Arc::clone(ai_service) as Arc<dyn ProjectLlm>,
            profiles: Arc::clone(insight_scan_reads),
            server_products: server_products.clone(),
            dashboard_url: format!("{}/dashboard", composition.config.base_url()),
            product_name: deps
                .branding
                .product_name()
                .await
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| "OneUptime".to_string()),
        },
    );
    let dashboard_url = format!("{}/dashboard", composition.config.base_url());
    executors.register_job(
        github_run_outcome_sweep::JOB_NAME,
        Arc::new(GitHubRunOutcomesExecutor {
            sweep: GitHubRunOutcomeSweep::new(
                pool.clone(),
                composition.database.service(),
                ou_ai::GitHubApp::from_settings(
                    env.get_non_empty("GITHUB_APP_ID").as_deref(),
                    env.get_non_empty("GITHUB_APP_PRIVATE_KEY").as_deref(),
                )
                .map(Arc::new),
                dashboard_url.clone(),
            ),
            code_hosts: CodeHostRunOutcomeSweep::new(
                pool.clone(),
                code_hosts.clone(),
                dashboard_url,
            ),
        }),
    );
    executors.register_job(
        ou_ai::code_fix::runner_token::REVOKE_MINTED_TOKENS_JOB_NAME,
        Arc::new(RevokeMintedTokensExecutor { code_hosts }),
    );
}

pub async fn start_with_auth(
    composition: &Composition,
    auth_resolver: Arc<dyn AuthResolver>,
) -> Result<BackgroundJobs, String> {
    let env = &composition.env;
    let pool = composition.datastores.postgres.clone();
    let queue = PgQueueBackend::new(pool.clone());
    let mut config = WorkerConfig::from_env(env);
    config.ee_enabled = composition.edition.is_enterprise();
    let mut warnings = std::mem::take(&mut config.warnings);
    let announces = env.parse_switch(
        "CACHE_GENERATIONS_PUBSUB_ENABLED",
        true,
        false,
        &mut warnings,
    );
    let server_products =
        ServerProducts::from_env(composition.database.service(), env, &mut warnings);
    let max_requests_per_job = max_requests_per_job_from_env(env, &mut warnings);
    let sweep_inline_only = monitor_sweep_inline_only(env, &mut warnings);
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    let app_cache = composition.datastores.app_cache();
    let cache: Arc<dyn CacheBackend> = composition.datastores.cache_backend();
    // Monitors are judged and the admins alerted while Valkey is away too.
    let lock: Arc<dyn DistributedLock> = composition.datastores.lock_while_away_too();
    let run_recorder: Arc<dyn ScheduledJobRunRecorder> = match &composition.datastores.cache {
        Some(valkey) => Arc::new(ValkeyRunRecorder::new(valkey.client().clone())),
        None => Arc::new(PgRunRecorder::new(pool.clone())),
    };
    let queue = Arc::new(queue);
    let runtime = Arc::new(WorkerRuntime::new(
        config,
        Arc::clone(&queue) as Arc<dyn WorkerQueueBackend>,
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

    let monitors = build_monitor_stack(MonitorStackInputs {
        composition,
        pool: &pool,
        env,
        auth_resolver: Arc::clone(&auth_resolver),
        app_cache: Arc::clone(&app_cache),
        cache: Arc::clone(&cache),
        lock: Arc::clone(&lock),
        max_requests_per_job,
        sweep_inline_only,
    })
    .await;

    let workflow_engine = crate::workflow::engine_with_env(
        &composition.datastores,
        &composition.database,
        &composition.config,
        env,
        &composition.edition,
    );
    let workflow_executor = Arc::new(WorkflowJobExecutor::new(workflow_engine));

    let runbook_limits: Arc<dyn RateLimitStore> = Arc::new(CacheRateLimitStore::new(app_cache));
    let runbook_store = Arc::new(PgRunbookStore::new(pool.clone()).with_encryption_secrets(
        crate::keys::encryption_secret(&composition.env),
        composition.env.previous_encryption_secret(),
    ));
    let runbook_signing_key = crate::keys::token_signing_key(&pool, env)
        .await
        .map_err(|err| format!("the background jobs cannot start: {err}"))?;
    let ai_service =
        crate::features::build_ai_service_for_composition(composition, &runbook_signing_key);
    let runbook_step_executor = crate::features::runbook_step_executor_on(Arc::clone(&ai_service));
    let insight_scan_reads = insight_scan_telemetry(composition, Arc::clone(&auth_resolver));
    let jobs_code_tasks = crate::features::code_tasks_for_jobs(
        composition,
        Arc::clone(&auth_resolver),
        &runbook_signing_key,
        Arc::clone(&insight_scan_reads),
        Arc::clone(&ai_service) as Arc<dyn ProjectLlm>,
    );
    let pg_runbook = PgRunbookServerState::with_store(
        runbook_store,
        runbook_step_executor,
        ServerSecurityConfig::default(),
        Some(auth_resolver),
        Some(runbook_limits),
        "runbook:",
        composition.datastores.cache_backend(),
    );
    let runbook_executor = Arc::new(RunbookJobExecutor::with_pg_store(
        pg_runbook.engine(),
        pg_runbook.store(),
    ));

    let deps = executor_deps_watching(
        composition,
        announces,
        scheduled_job_records(&runtime, &composition.datastores),
    );
    composition.database.on_call_run_feed().fill(Arc::new(
        PagingFeed::new(
            pool.clone(),
            composition.database.service(),
            DashboardUrl::from_env(env),
        )
        .with_run_messages(RunMessageConfig {
            encryption_secret: crate::keys::encryption_secret(env),
            previous_encryption_secret: env.previous_encryption_secret(),
            ..RunMessageConfig::default()
        })
        .with_workspace_messaging(Arc::clone(&deps.workspace_messaging))
        .with_cache(Arc::clone(&cache)),
    ));
    composition
        .database
        .set_undelivered_levels(Arc::new(undelivered_levels(&deps)));

    let external_mcp =
        crate::features::external_mcp_access(env, &composition.datastores, &composition.database);
    let mut executors = DomainExecutorRegistry::ported_only();
    register_core_and_security_executors(
        &mut executors,
        CoreSecurityExecutorsInput {
            composition,
            pool: &pool,
            env,
            deps: &deps,
            ai_service: &ai_service,
            jobs_code_tasks: &jobs_code_tasks,
        },
    );
    register_ai_and_code_executors(
        &mut executors,
        AiCodeExecutorsInput {
            composition,
            pool: &pool,
            env,
            cache: &cache,
            deps: &deps,
            server_products: &server_products,
            runbook_signing_key: &runbook_signing_key,
            ai_service: &ai_service,
            insight_scan_reads: &insight_scan_reads,
            jobs_code_tasks: &jobs_code_tasks,
            external_mcp: &external_mcp,
        },
    )
    .await;

    ou_monitor::incoming_jobs::register_executors(&mut executors, monitors.check_heartbeat);
    register_server_monitor_executor(&mut executors, monitors.server_monitor_executor);
    register_probe_behind_executor(
        &mut executors,
        Arc::new(ProbeBehindExecutor::new(
            pool.clone(),
            Arc::clone(&monitors.probe_status_evaluator),
        )),
    );
    register_probe_status_monitor_executor(&mut executors, monitors.probe_status_evaluator);
    executors.register_job(
        "IncomingEmailMonitor:CheckOnlineStatus",
        monitors.incoming_email_online_executor,
    );
    executors.register_job(
        "NetworkDeviceMonitor:CheckStalePolls",
        monitors.network_device_stale_executor,
    );
    register_telemetry_monitor_executor(&mut executors, Arc::clone(&monitors.telemetry_evaluator));
    executors.register_job(
        "TelemetryMonitor:MonitorTelemetryMonitor",
        Arc::new(TelemetryMonitorSweepExecutor::new(Arc::clone(
            &monitors.telemetry_evaluator,
        ))),
    );
    register_data_observability_executors(
        &mut executors,
        &deps,
        composition.datastores.clickhouse.clone(),
        server_products.clone(),
    );
    crate::enterprise::register_worker_jobs(
        composition.edition.module(),
        &mut executors,
        &deps,
        env,
        &composition.datastores,
    );
    let shadowed = executors.shadowed_domain_jobs();
    if !shadowed.is_empty() {
        return Err(format!(
            "worker startup refused: jobs shadow ou-workers domain executors without being listed in RUN_BY_A_DOMAIN_CRATE: {}",
            shadowed.join(", ")
        ));
    }
    runtime.init_catalog(executors).await.map_err(not_started)?;
    ou_monitor::ingest_jobs::register(
        &runtime,
        &[
            monitors.probe_check_job,
            monitors.incoming_request_job,
            monitors.incoming_request_pending_job,
            monitors.monitor_sweep_evaluation_job,
            monitors.server_monitor_job,
            monitors.incoming_email_job,
        ],
    );
    register_monitor_raw_ingest_consumers(
        &runtime,
        MonitorRawIngestConsumers {
            pool: pool.clone(),
            clickhouse: composition.datastores.clickhouse.clone(),
            evaluator: monitors.evaluator,
            monitor_keys: monitors.monitor_keys,
            key_secrets: monitors.key_secrets,
            server_monitor_job: monitors.server_monitor_job_concrete,
            incoming_email_job: monitors.incoming_email_job_concrete,
        },
    );
    register_telemetry_monitor_evaluation(&runtime, monitors.telemetry_evaluator);
    workflow_executor.register_on(&runtime);
    runbook_executor.register_on(&runtime);
    register_queue_consumers(&runtime, &deps);

    let ai_clickhouse =
        crate::features::ai_clickhouse_query_client(env, &composition.datastores.clickhouse);
    let remediation = ou_ai::auto_remediation::RemediationServices::new(
        pool.clone(),
        Arc::clone(&deps.service),
        Arc::clone(&deps.workspace_messaging),
    )
    .with_product_name(deps.branding.product_name().await)
    .with_dashboard_url(Some(composition.config.base_url().to_owned()))
    .with_clickhouse(ai_clickhouse.clone())
    .with_server_products(server_products.clone())
    .with_external_mcp(Some(external_mcp.clone()));
    register_live_ai_investigation_consumer(
        &runtime,
        QueuedRunServices {
            pool: pool.clone(),
            clickhouse: ai_clickhouse,
            project_llm: ai_service as Arc<dyn ProjectLlm>,
            run_limits: Arc::new(
                ou_ai::PgAiRunLimitsReader::new(pool.clone()).with_dashboard_url(Some(format!(
                    "{}/dashboard",
                    composition.config.base_url()
                ))),
            ),
            external_mcp: Some(external_mcp),
            model_service: Some(composition.database.service()),
            remediation: Some(remediation),
            recording_sample_percent: composition.config.ai_investigation_recording_sample_percent,
        },
        Some(server_products),
    );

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

    if let Some(valkey) = &composition.datastores.cache {
        let _ = ou_workers::bullmq_cutover::warn_on_legacy_bullmq_backlog(valkey).await;
    }

    let clickhouse = health::check_clickhouse(&composition.datastores.clickhouse)
        .await
        .is_ok();
    runtime
        .open_boot_gate(true, clickhouse)
        .map_err(not_started)?;
    if let Err(err) = requeue_waiting_workflows_on_boot(&pool, queue.as_ref()).await {
        tracing::warn!(error = %err, "failed to recover Waiting workflows on worker boot");
    }
    let jobs_share = composition.datastores.connection_shares(env);
    let max_jobs = jobs_share.queue_job_connections.saturating_sub(2).max(1);
    let settings = DriverSettings::for_shutdown_within(Duration::from_millis(
        composition.config.graceful_shutdown_timeout_ms,
    ))
    .with_max_concurrent_jobs(usize::try_from(max_jobs).unwrap_or(usize::MAX));
    let driver = drive(
        Arc::clone(&runtime),
        settings,
        shutting_down(composition.gate.clone()),
    );
    Ok(BackgroundJobs { runtime, driver })
}

/// The scheduled jobs `runtime` registers, with the records their runs leave
/// in Valkey (HA mode) or PostgreSQL (`ou_scheduled_job_runs`, single-node
/// zero-Valkey mode), for OneUptime Health.
pub fn scheduled_job_records(
    runtime: &WorkerRuntime,
    datastores: &Datastores,
) -> Option<Arc<dyn ScheduledJobsSource>> {
    match &datastores.cache {
        Some(valkey) => Some(Arc::new(RegisteredJobRecords::new(
            Arc::clone(runtime.dictionary()),
            Arc::clone(valkey),
        ))),
        None => Some(Arc::new(PgRegisteredJobRecords::new(
            Arc::clone(runtime.dictionary()),
            datastores.postgres.clone(),
        ))),
    }
}

/// What the ported jobs' executors read and write through: `composition`'s
/// PostgreSQL, records' service, ClickHouse, active cache backend (plus the
/// concrete Valkey handle when running in HA mode), the name the product goes
/// by, the server's environment, whether it bills its projects, and the
/// workspace engine that posts to records' channels. Cache generations are
/// announced through the active pub/sub backend where `announces`.
pub fn executor_deps(composition: &Composition, announces: bool) -> ExecutorDeps {
    executor_deps_watching(composition, announces, None)
}

/// [`executor_deps`] of a process whose worker's scheduled jobs OneUptime
/// Health looks at (`scheduled_jobs`), in what its record of findings checks.
fn executor_deps_watching(
    composition: &Composition,
    announces: bool,
    scheduled_jobs: Option<Arc<dyn ScheduledJobsSource>>,
) -> ExecutorDeps {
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
    // Which Enterprise features work now: what the on-call pages, the
    // notifications, OneUptime Health and the Outage Notifications ask before
    // they reach or speak of a custom channel.
    let enterprise_features = crate::licensing::server_features(
        composition.edition.is_enterprise(),
        crate::billing_enabled(&composition.env),
        composition.database.licensing(),
    );
    // OneUptime Health's checks, as the Admin Dashboard makes them, for the
    // Workers' record of what they find (`InstanceHealth:RecordFindings`).
    let installation_health = Arc::new(
        ou_admin::server_health_evaluator(
            composition.datastores.postgres.clone(),
            &composition.env,
            composition.edition.is_enterprise(),
            Some(Arc::new(composition.datastores.clickhouse.clone())),
            Some(Arc::clone(&cache)),
        )
        .with_read_replica(composition.datastores.read_replica.clone())
        .with_scheduled_jobs(scheduled_jobs)
        .with_update_source(Some(Arc::new(
            ou_workers::update_check::HealthUpdates::new(
                composition.datastores.postgres.clone(),
                &composition.env,
                crate::billing_enabled(&composition.env),
            ),
        )))
        .with_license_source(Some(Arc::new(
            crate::licensing::health::HealthLicense::new(
                composition.database.licensing(),
                crate::billing_enabled(&composition.env),
            ),
        )))
        .with_enterprise_features(Arc::clone(&enterprise_features))
        .with_extended_channel_source(Some(Arc::new(
            ou_workers::executors::server_sending_states::HealthExtendedChannels::new(
                composition.datastores.postgres.clone(),
            ),
        )))
        .with_workspace_app_source(Some(Arc::new(
            ou_workers::executors::workspace_app_health::HealthWorkspaceApps::new(
                composition.datastores.postgres.clone(),
                |name| composition.env.get(name).map(str::to_string),
            ),
        )))
        .with_server_setup_source(Some(crate::core_domain::server_setup_source(
            &composition.config,
            &composition.env,
            &composition.datastores,
            &composition.database,
            &composition.edition,
            Arc::clone(&cache),
        )))
        .with_device_poll_capacity(Some(Arc::new(
            ou_domain_core::probe_capacity_health::HealthDevicePollCapacity::new(
                composition.datastores.postgres.clone(),
                Some(Arc::clone(&cache)),
            ),
        ))),
    );
    let mut deps = ExecutorDeps::new(
        composition.datastores.postgres.clone(),
        composition.database.service(),
        cache,
    )
    .with_clickhouse(composition.datastores.clickhouse.clone())
    .with_branding(branding)
    .with_env(composition.env.clone())
    .with_billing_enabled(crate::billing_enabled(&composition.env))
    .with_enterprise_edition(composition.edition.is_enterprise())
    .with_enterprise_features(enterprise_features)
    .with_installation_health(installation_health)
    .with_mail_service(mail_service)
    .with_on_call_policy_starter(Arc::new(DomainRecordOnCallPolicyStarter {
        pool: composition.datastores.postgres.clone(),
        run_feed: composition.database.on_call_run_feed(),
    }))
    .with_workspace_messaging(Arc::new(composition.database.workspace_messaging()))
    .with_trial_gate(composition.database.trial_gate())
    // What a cloud connection's read reads of its cloud's metrics goes through the process's
    // own ingest where it runs Telemetry (#14927).
    .with_telemetry_importer(Arc::new(
        crate::telemetry_import::ServerTelemetryImporter::new(
            composition.otlp_service(),
            crate::probes::ClickHouseInserts::new(composition.datastores.clickhouse.clone()),
            Arc::new(
                composition
                    .database
                    .project_admission(composition.datastores.postgres.clone()),
            ),
        ),
    ));
    if let Some(valkey) = &composition.datastores.cache {
        deps = deps.with_valkey(Arc::clone(valkey));
    }
    // One engine for the on-call user groups, which keeps the Microsoft Teams
    // tokens it reads between the job's runs.
    let workspace_user_groups =
        ou_workers::executors::workspace_user_groups::workspace_user_groups_of(&deps);
    // And one poster as projects' bots, which keeps the Microsoft Teams bot's token.
    let workspace_bot_posts =
        ou_workers::executors::workspace_summaries::workspace_bot_posts_of(&deps);
    deps = deps
        .with_workspace_user_groups(Arc::new(workspace_user_groups))
        .with_workspace_bot_posts(workspace_bot_posts)
        .with_claims(composition.datastores.atomic_cache());
    if announces {
        deps.with_pubsub(composition.datastores.pubsub_backend())
    } else {
        deps
    }
}

/// Starts real on-call policy executions for `RecordCreatedFollowUp` jobs
/// (`Incident`, `Alert`, `IncidentEpisode`, `AlertEpisode`) via `ou-domain-incidents`
/// before `onCallPoliciesStartedAt` is stamped (#14413).
struct DomainRecordOnCallPolicyStarter {
    pool: PgPool,
    run_feed: OnCallRunFeedRelay,
}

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
        let scheduled =
            schedule_on_call_policies_for_record(&self.pool, kind, project_id, record_id)
                .await
                .map_err(|err| err.to_string())?;
        for run_id in scheduled.execution_log_ids {
            self.run_feed
                .tell_run(run_id, OnCallRunFeedNews::Created)
                .await;
        }
        Ok(())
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
    let outcome = match caught(handler.run(ctx)).await {
        Ok(ran) => ran.map_err(|err| err.to_string()),
        Err(panicked) => Err(panicked.to_string()),
    };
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
    tokio::spawn(essential("The background jobs", async move {
        let outcome = runtime.run(settings, shutdown).await;
        log_how_they_stopped(&outcome);
        outcome
    }))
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
    gate.wait_for_shutdown().await;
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
    deps: &ExecutorDeps,
    clickhouse: ClickHouseClient,
    server_products: ServerProducts,
) {
    // The checks' metric names are listed in each project's metric catalog, as Node's are.
    let executor: Arc<dyn DomainJobExecutor> = Arc::new(DataObservabilityCheckExecutor {
        pool: deps.pool.clone(),
        writer: ClickHouseMetricRowsWriter::new(
            clickhouse,
            Some(MetricCatalog {
                pool: deps.pool.clone(),
                service: Arc::clone(&deps.service),
                valkey: deps.valkey.clone(),
            }),
        ),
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

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::LocalCacheBackend;
    use ou_workers::cron::WorkerJobHandler;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug)]
    struct CountingHandler(Arc<AtomicUsize>);

    #[async_trait]
    impl WorkerJobHandler for CountingHandler {
        async fn run(&self, _ctx: WorkerJobContext) -> Result<(), HandlerError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[tokio::test]
    async fn standby_server_alerts_and_not_started_cover_missing_busy_and_live_paths(
    ) -> Result<(), Box<dyn std::error::Error>> {
        crate::test_logged();
        let err_msg = not_started(WorkerError::Queue("down".into()));
        assert!(err_msg.contains("the background jobs cannot start"));

        let dict = JobDictionary::new();
        let lock = LocalCacheBackend::new(16);
        // Missing handler returns Err
        let missing = run_standby_server_alerts(&dict, &lock).await;
        assert!(missing.is_err());

        // Registered handler skips when lease is already held, then runs once lease is released
        let ran = Arc::new(AtomicUsize::new(0));
        dict.register_handler(
            SERVER_ALERTS_TELL_MASTER_ADMINS,
            Some(5_000),
            Arc::new(CountingHandler(Arc::clone(&ran))),
        );
        let held = lock
            .acquire(SERVER_ALERTS_LEASE_KEY, SERVER_ALERTS_LEASE_TTL)
            .await?
            .ok_or("expected lease")?;
        run_standby_server_alerts(&dict, &lock).await?;
        assert_eq!(ran.load(Ordering::SeqCst), 0);
        lock.release(&held).await?;

        run_standby_server_alerts(&dict, &lock).await?;
        assert_eq!(ran.load(Ordering::SeqCst), 1);
        Ok(())
    }
}
