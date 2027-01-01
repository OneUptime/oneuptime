//! The background jobs (`ou_workers`): Node's queue workers and cron jobs,
//! on Node's queues and schedules in PostgreSQL (#14114), as the Node app's
//! Workers feature set runs them on BullMQ.
//!
//! They start once the boot's steps are done, with the executors of the 351
//! core jobs, all 5 background queue consumers (`MarketingEvent`, `AuditLogWrite`,
//! `RecordCreatedFollowUp`, `AIInvestigation`, `Telemetry`),
//! `ou-monitor`'s `MonitorIngest` / `TelemetryMonitorEvaluation` consumers and
//! `IncomingRequestMonitor:CheckHeartbeat` sweep, `Workflow` / `Runbook` job
//! executors, Enterprise worker jobs (when running Enterprise), and the local
//! `ServerAlerts:Standby` 1-minute failover timer.
//!
//! How the runs of scheduled jobs end is recorded in PostgreSQL
//! (`PgRunRecorder`, `ou_scheduled_job_runs`), for OneUptime Health.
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
use ou_ai::production_review::runner::ProductionReviewRunner;
use ou_ai::{ProjectLlm, QueuedRunServices};
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_base_api::{AuthResolver, PgAuthResolver};
use ou_cache::{CacheBackend, DistributedLock};
use ou_config::EnvSource;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::monitor_metric_retention::MonitorMetricRetention;
use ou_db_pg::server_products::ServerProducts;
use ou_domain_incidents::postmortem_drafts::PostmortemDrafter;
use ou_domain_incidents::public_note_approvals::PublicNoteAsks;
use ou_domain_incidents::record_on_call::FollowUpPaging;
use ou_domain_platform::data_observability::bi_refresh_check::check_all_bi_refreshes;
use ou_domain_platform::data_observability::metric_rows::{
    ClickHouseMetricRowsWriter, MetricCatalog,
};
use ou_domain_platform::data_observability::pipeline_schedule_check::check_all_pipelines;
use ou_domain_platform::data_observability::product_check::check_all_products;
use ou_domain_platform::data_observability::reconciliation_compare::compare_all_reconciliations;
use ou_domain_platform::security_case_ai_runs::CaseRunServices;
use ou_domain_platform::security_case_pull_request_follower::{
    SecurityCasePullRequestFollower, FOLLOW_LINKED_PULL_REQUESTS_JOB,
};
use ou_domain_platform::security_case_step_checks::{
    SecurityCaseStepCheckExecutor, CHECK_RESPONSE_STEPS_JOB, CHECK_RESPONSE_STEPS_NOW_JOB,
};
use ou_domain_security::playbook::run_hooks::EngineOneStepRunStarter;
use ou_frontend_host::spa::ProductBrandingProvider;
use ou_jobs::PgJobQueue;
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
use ou_monitor::records::MonitorRecords;
use ou_monitor::telemetry_monitor::{
    register_probe_status_monitor_executor, register_server_monitor_executor,
    register_telemetry_monitor_evaluation, register_telemetry_monitor_executor, CheckMemory,
    CheckServerOnlineStatusExecutor, IncomingEmailIngestJob, ProbeStatusMonitorEvaluator,
    ServerMonitorIngestJob, TelemetryMonitorEvaluator, TelemetryMonitorSweepExecutor,
};
use ou_runbook::{PgRunbookServerState, RunbookJobExecutor, ServerSecurityConfig};
use ou_runtime::StartupGate;
use ou_security::{CacheRateLimitStore, RateLimitStore};
use ou_workers::bullmq_cutover::{finish_node_work, NodeWorkers, Schedules};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, JobDictionary, WorkerJobContext};
use ou_workers::execution::{JobDeadline, PgCronLeaseStore};
use ou_workers::owner_dispatch::{
    all_owner_notification_jobs, OwnerNotificationDispatcher, OwnerProductGate, PgOwnerProbeRunner,
};
use ou_workers::queues::{QueueName, ALL_QUEUES};
use ou_workers::scheduled_job_records::PgRegisteredJobRecords;
use ou_workers::{
    register_executors, register_queue_consumers, BrandingSource, CacheServerAlertsCheckStore,
    DriverSettings, ExecutorDeps, OneUptimeBranding, PgProcessRegistry, PgQueueBackend,
    PgRunRecorder, WorkerConfig, WorkerError, WorkerQueueBackend, WorkerRunReport, WorkerRuntime,
};
use ou_workflow::WorkflowJobExecutor;
use serde_json::json;
use sqlx::PgPool;
use tokio::task::JoinHandle;

use crate::accepted_batches::AcceptedBatchRoutes;
#[cfg(any(test, feature = "testkit"))]
use crate::auth;
use crate::core_domain;
use crate::datastores::{session_pool, Datastores};
use crate::enterprise::EnterpriseBranding;
use crate::features::{Composition, SharedWiring, WiringParts};

mod ai_executors;
mod monitor_and_video;
mod monitor_test_results;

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
    recover_waiting_workflows, register_monitor_raw_ingest_consumers, register_wave4_executors,
    snmp_trap_history, MonitorRawIngestConsumers, NetworkDeviceStalePollsExecutor,
    LEFT_TO_NODE_AT_MOST, LOOKED_AGAIN_AFTER,
};

/// How long one look of `ServerAlerts:Standby` may take (15 minutes, Node's
/// `INSTANCE_HEALTH_JOB_TIMEOUT_IN_MINUTES`).
const SERVER_ALERTS_STANDBY_TIMEOUT: Duration = Duration::from_secs(15 * 60);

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
/// monitor-status writes, and what every role shares, when the caller holds neither yet.
#[cfg(any(test, feature = "testkit"))]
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
    let signing_key =
        crate::keys::token_signing_key(&composition.datastores.postgres, &composition.env)
            .await
            .map_err(|err| format!("the background jobs cannot start: {err}"))?;
    let shared = SharedWiring::build(WiringParts::of_composition(
        composition,
        &signing_key,
        &resolver,
    ));
    start_with(composition, &resolver, &signing_key, &shared).await
}

struct MonitorStack {
    evaluator: PgMonitorEvaluator,
    telemetry_evaluator: Arc<TelemetryMonitorEvaluator>,
    probe_status_evaluator: Arc<ProbeStatusMonitorEvaluator>,
    server_monitor_executor: Arc<CheckServerOnlineStatusExecutor>,
    incoming_email_online_executor: Arc<IncomingEmailOnlineStatusExecutor>,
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
    check_memory: CheckMemory,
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
        check_memory,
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
            .with_run_feed(composition.database.on_call_run_feed())
            .with_waiting_records(PgJobQueue::new(pool.clone())),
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
        evaluator = evaluator.with_valkey(valkey.as_ref().clone());
    }
    let telemetry_evaluator = TelemetryMonitorEvaluator::new(
        pool.clone(),
        composition.datastores.clickhouse.clone(),
        evaluator.clone(),
    );
    let telemetry_evaluator = Arc::new(telemetry_evaluator.with_memory(check_memory));
    let probe_status_evaluator = Arc::new(ProbeStatusMonitorEvaluator::new(
        pool.clone(),
        evaluator.clone(),
    ));
    let incoming_email_online_executor = Arc::new(IncomingEmailOnlineStatusExecutor::new(
        pool.clone(),
        evaluator.clone(),
    ));
    let known_keys = KnownKeys::new(Arc::clone(&cache));
    let monitor_keys = MonitorKeys::new(pool.clone(), key_secrets.clone());
    let ir_stores = composition.incoming_request_stores().await;
    let monitor_ingest_sink: Arc<dyn MonitorIngestQueueSink> =
        Arc::new(PgMonitorIngestQueueSink::new(pool.clone()));
    let server_monitor_executor = Arc::new(
        CheckServerOnlineStatusExecutor::new(
            pool.clone(),
            evaluator.clone(),
            Arc::clone(&cache),
            Arc::clone(&lock),
        )
        .with_sweep_queue(Arc::clone(&monitor_ingest_sink))
        .with_inline_only(sweep_inline_only),
    );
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
    let incoming_email_job_concrete = Arc::new(
        IncomingEmailIngestJob::new(evaluator.clone(), monitor_keys)
            .with_inbound_domain(env.get_non_empty("INBOUND_EMAIL_DOMAIN"))
            .with_workflow_runs(composition.database.workflow_runs()),
    );
    let incoming_email_job: Arc<dyn IngestJob> =
        Arc::clone(&incoming_email_job_concrete) as Arc<dyn IngestJob>;
    let check_heartbeat = CheckHeartbeat::new(pool.clone(), evaluator.clone(), cache, lock)
        .with_known_keys(known_keys, key_secrets)
        .with_received_at_store(ir_stores.received_at)
        .with_pending_store(ir_stores.pending)
        .with_sweep_queue(monitor_ingest_sink)
        .with_inline_only(sweep_inline_only);

    MonitorStack {
        evaluator,
        telemetry_evaluator,
        probe_status_evaluator,
        server_monitor_executor,
        incoming_email_online_executor,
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
    shared: &'a SharedWiring,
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
        shared,
    } = input;
    let ai_service = &shared.ai.ai_service;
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
    ou_domain_platform::status_page_subscribers::register_first_messages(
        executors,
        Arc::clone(&shared.platform),
    );
    ou_ai::owner_notices::register_executors(executors, deps);
    let watched_tables =
        crate::data_observability_desk::watched_table_billing(env, &composition.database);
    ou_domain_platform::tool_import::worker::register_run_job(
        executors,
        deps,
        watched_tables.pays_as_it_goes.clone(),
    );
    ou_domain_platform::data_observability::store_scanner::register_watched_table_jobs(
        executors,
        deps,
        watched_tables,
    );
    ou_domain_security::register_executors_with_code_tasks(
        executors,
        deps,
        Arc::clone(&shared.code_tasks),
    );
    ou_domain_platform::data_security::ai::executor::register_executors_with_code_tasks(
        executors,
        deps,
        Arc::clone(ai_service) as Arc<dyn ProjectLlm>,
        Some(Arc::clone(&shared.code_tasks)),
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
                ),
            )),
        ),
    );
    register_wave4_executors(
        executors,
        pool.clone(),
        env.clone(),
        shared.incidents.call_transcripts.clone(),
    );
}

struct AiCodeExecutorsInput<'a> {
    composition: &'a Composition,
    pool: &'a PgPool,
    env: &'a EnvSource,
    cache: &'a Arc<dyn CacheBackend>,
    deps: &'a ExecutorDeps,
    server_products: &'a ServerProducts,
    shared: &'a SharedWiring,
    external_mcp: &'a ou_ai::external_mcp::toolkit::ExternalMcpAccess,
}

/// Registers what OneUptime AI and Code do in the background. Answers what does the production
/// reviews, which go on behind their job.
async fn register_ai_and_code_executors(
    executors: &mut DomainExecutorRegistry,
    input: AiCodeExecutorsInput<'_>,
) -> ProductionReviewRunner {
    let AiCodeExecutorsInput {
        composition,
        pool,
        env,
        cache,
        deps,
        server_products,
        shared,
        external_mcp,
    } = input;
    let (ai_service, code_tasks, telemetry_reads) = (
        &shared.ai.ai_service,
        &shared.code_tasks,
        &shared.telemetry_reads,
    );
    crate::remediation_jobs::register_executors(
        executors,
        deps,
        server_products.clone(),
        format!("{}/dashboard", composition.config.base_url()),
        external_mcp.clone(),
        Arc::clone(code_tasks),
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
            .with_telemetry_reads(Arc::clone(telemetry_reads))
            .with_code_fixes(Arc::clone(code_tasks))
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
    let chat_importer = composition
        .otlp_service()
        .map(|otlp| Arc::new(OtlpChatImporter::new(otlp)) as Arc<dyn ChatSpanImporter>);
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
                Arc::clone(telemetry_reads),
            )
            .with_round_two(
                Arc::clone(code_tasks),
                Arc::clone(ai_service) as Arc<dyn ProjectLlm>,
            ),
        }),
    );
    let production_reviews = crate::production_reviews::register_executors(
        executors,
        deps,
        crate::production_reviews::ReviewJobs {
            env,
            datastores: &composition.datastores,
            database: &composition.database,
            llm: Arc::clone(ai_service) as Arc<dyn ProjectLlm>,
            profiles: Arc::clone(telemetry_reads),
            server_products: server_products.clone(),
            gate: composition.gate.clone(),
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
    production_reviews
}

/// Starts the background jobs of `composition`'s server on its PostgreSQL job
/// queue (its tables made: [`ensure_queue`]) and active cache/lock backend:
/// the core executors, all 5 background queue consumers, `ou-monitor`'s
/// `MonitorIngest` / `TelemetryMonitorEvaluation` consumers and
/// `IncomingRequestMonitor:CheckHeartbeat`, `Workflow` / `Runbook` executors,
/// `PgRunRecorder`, the
/// local `ServerAlerts:Standby` timer, the boot gate, and the driver. What they
/// share with the server's other parts is `shared`.
pub(crate) async fn start_with(
    composition: &Composition,
    auth: &Arc<PgAuthResolver>,
    signing_key: &TokenSigningKey,
    shared: &SharedWiring,
) -> Result<BackgroundJobs, String> {
    let env = &composition.env;
    let parts = WiringParts::of_composition(composition, signing_key, auth);
    let pool = composition.datastores.postgres.clone();
    let queue = PgQueueBackend::new(pool.clone()).hearing_on(session_pool(env));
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
    let check_memory = CheckMemory::from_env(env, &mut warnings);
    let sweep_inline_only = monitor_sweep_inline_only(env, &mut warnings);
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    let app_cache = composition.datastores.app_cache();
    let cache: Arc<dyn CacheBackend> = composition.datastores.cache_backend();
    // Monitors are judged and the admins alerted while Valkey is away too.
    let lock: Arc<dyn DistributedLock> = composition.datastores.lock_while_away_too();
    let queue = Arc::new(queue);
    let runtime = Arc::new(
        WorkerRuntime::new(
            config,
            Arc::clone(&queue) as Arc<dyn WorkerQueueBackend>,
            Arc::new(PgCronLeaseStore::new(pool.clone())),
            Arc::clone(&cache),
            Arc::new(PgProcessRegistry::new(pool.clone())),
            Arc::new(PgRunRecorder::new(pool.clone())),
            Arc::new(OwnerNotificationDispatcher::new(
                all_owner_notification_jobs(),
                Arc::new(PgOwnerProbeRunner::new(pool.clone())),
                Arc::new(ServerProductsGate(server_products.clone())),
            )),
        )
        .after(node_workers(composition)),
    );

    let monitors = build_monitor_stack(MonitorStackInputs {
        composition,
        pool: &pool,
        env,
        auth_resolver: parts.resolver(),
        app_cache: Arc::clone(&app_cache),
        cache: Arc::clone(&cache),
        lock: Arc::clone(&lock),
        max_requests_per_job,
        check_memory,
        sweep_inline_only,
    })
    .await;

    let workflow_executor = Arc::new(WorkflowJobExecutor::new(Arc::clone(
        &shared.workflow_engine,
    )));

    let runbook_limits: Arc<dyn RateLimitStore> = Arc::new(CacheRateLimitStore::new(app_cache));
    let pg_runbook = PgRunbookServerState::with_store(
        crate::features::runbook_store(&composition.env, &composition.datastores),
        crate::features::runbook_step_executor(parts, Arc::clone(&shared.ai.ai_service)),
        ServerSecurityConfig::default(),
        Some(parts.resolver()),
        Some(runbook_limits),
        "runbook:",
        composition.datastores.cache_backend(),
    );
    let runbook_executor = Arc::new(RunbookJobExecutor::with_pg_store(
        pg_runbook.engine(),
        pg_runbook.store(),
    ));

    // The approvers of a public note are asked through the approvals its routes decide with,
    // which sign the buttons they press.
    let deps = executor_deps_of(composition, announces, Some(&runtime))
        .with_public_note_approvals(Arc::new(shared.incidents.public_note_asks().clone()));
    let external_mcp =
        crate::features::external_mcp_access(env, &composition.datastores, &composition.database);
    let mut executors = DomainExecutorRegistry::ported_only();
    let deps = deps.with_shutdown_signal(runtime.shutdown_begun());
    register_core_and_security_executors(
        &mut executors,
        CoreSecurityExecutorsInput {
            composition,
            pool: &pool,
            env,
            deps: &deps,
            shared,
        },
    );
    let production_reviews = register_ai_and_code_executors(
        &mut executors,
        AiCodeExecutorsInput {
            composition,
            pool: &pool,
            env,
            cache: &cache,
            deps: &deps,
            server_products: &server_products,
            shared,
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
        Arc::new(NetworkDeviceStalePollsExecutor::new(
            monitors.evaluator.clone(),
            deps.clone(),
        )),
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
    crate::written_behind::register_executors(
        &mut executors,
        deps.pool.clone(),
        composition.datastores.clickhouse.clone(),
        composition.database.metrics_behind(),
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
    let message_jobs = vec![
        Arc::clone(&monitors.incoming_request_job),
        Arc::clone(&monitors.incoming_email_job),
    ];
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
            snmp_trap_history: snmp_trap_history(composition),
            evaluator: monitors.evaluator,
            server_monitor_job: monitors.server_monitor_job_concrete,
            incoming_email_job: monitors.incoming_email_job_concrete,
            message_jobs,
        },
    );
    register_telemetry_monitor_evaluation(&runtime, monitors.telemetry_evaluator);
    workflow_executor.register_on(&runtime);
    runbook_executor.register_on(&runtime);
    register_queue_consumers(&runtime, &deps);
    // What custom probes report of the databases they read (#17693).
    ou_domain_platform::probe_data_queues::register_probe_data_queues(
        &runtime,
        &deps,
        crate::data_observability_desk::watched_table_billing(env, &composition.database),
    );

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
        CaseRunServices {
            runs: QueuedRunServices {
                pool: pool.clone(),
                clickhouse: ai_clickhouse,
                project_llm: Arc::clone(&shared.ai.ai_service) as Arc<dyn ProjectLlm>,
                run_limits: Arc::new(
                    ou_ai::PgAiRunLimitsReader::new(pool.clone()).with_dashboard_url(Some(
                        format!("{}/dashboard", composition.config.base_url()),
                    )),
                ),
                external_mcp: Some(external_mcp),
                model_service: Some(composition.database.service()),
                remediation: Some(remediation),
                recording_sample_percent: composition
                    .config
                    .ai_investigation_recording_sample_percent,
            },
            deps: deps.clone(),
            starter: Arc::new(EngineOneStepRunStarter::new(composition.database.service())),
        },
        Some(server_products),
    );

    let standby_store = Arc::new(CacheServerAlertsCheckStore::new(Arc::clone(&cache)));
    let dictionary_for_standby = Arc::clone(runtime.dictionary());
    runtime
        .start_server_alerts_standby(standby_store, Utc::now(), move || {
            let dictionary = Arc::clone(&dictionary_for_standby);
            async move { run_standby_server_alerts(&dictionary).await }
        })
        .map_err(not_started)?;

    runtime.open_boot_gate();
    start_recovery_of_waiting_workflows(composition, &pool, &queue);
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
        async move { production_reviews.finish().await },
    );
    let left_running = composition.datastores.left_in_valkey.as_ref();
    let deps = match left_running.and_then(|left| left.found_running()) {
        Some(valkey) => deps.with_valkey(valkey),
        None => deps,
    };
    tokio::spawn(finish_node_work(
        deps,
        queue,
        Some(Schedules {
            jobs: runtime.dictionary().active_schedules(),
            workflows: workflow_executor,
        }),
        shutting_down(composition.gate.clone()),
    ));
    Ok(BackgroundJobs { runtime, driver })
}

/// The workers of a Node.js release that may still run beside this server, where `composition` is
/// connected to the Valkey they would use.
fn node_workers(composition: &Composition) -> Option<NodeWorkers> {
    let valkey = composition.datastores.cache.as_deref()?;
    Some(NodeWorkers::on(valkey.clone()))
}

/// Has the workflow runs that sleep without a job go on ([`recover_waiting_workflows`]), beside the
/// workers: neither many of them nor a database that fails for a moment holds those back.
fn start_recovery_of_waiting_workflows(
    composition: &Composition,
    pool: &PgPool,
    queue: &Arc<PgQueueBackend>,
) {
    let node_workers = node_workers(composition);
    let node_has_stopped = async move {
        match node_workers {
            Some(node_workers) => node_workers.gone().await,
            None => false,
        }
    };
    tokio::spawn(recover_waiting_workflows(
        pool.clone(),
        Arc::clone(queue),
        LOOKED_AGAIN_AFTER,
        LEFT_TO_NODE_AT_MOST,
        node_has_stopped,
        shutting_down(composition.gate.clone()),
    ));
}

/// The scheduled jobs `runtime` registers, with the records their runs leave,
/// for OneUptime Health.
pub fn scheduled_job_records(
    runtime: &WorkerRuntime,
    datastores: &Datastores,
) -> Arc<dyn ScheduledJobsSource> {
    Arc::new(PgRegisteredJobRecords::new(
        Arc::clone(runtime.dictionary()),
        datastores.postgres.clone(),
    ))
}

/// What the ported jobs' executors read and write through: `composition`'s
/// PostgreSQL, records' service, ClickHouse, active cache backend (plus the
/// concrete Valkey handle when running in HA mode), the name the product goes
/// by, the server's environment, whether it bills its projects, and the
/// workspace engine that posts to records' channels. Cache generations are
/// announced through the active pub/sub backend where `announces`.
pub fn executor_deps(composition: &Composition, announces: bool) -> ExecutorDeps {
    executor_deps_of(composition, announces, None)
}

/// The queues `worker` takes jobs from, as its settings say: this is asked
/// before its consumers are registered. `SessionReplay` has none.
fn queues_taken_by(worker: &WorkerRuntime) -> Vec<&'static str> {
    let config = worker.config();
    if config.disable_queue_workers {
        return Vec::new();
    }
    ALL_QUEUES
        .iter()
        .filter(|queue| {
            **queue != QueueName::SessionReplay && config.worker_queues.is_worked_here(**queue)
        })
        .map(|queue| queue.as_str())
        .collect()
}

/// [`executor_deps`] of a process that runs `worker`, whose queues and
/// scheduled jobs OneUptime Health looks at in what its record of findings
/// checks.
fn executor_deps_of(
    composition: &Composition,
    announces: bool,
    worker: Option<&WorkerRuntime>,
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
        .with_queues_worked_here(worker.map(queues_taken_by).unwrap_or_default())
        .with_scheduled_jobs(
            worker.map(|worker| scheduled_job_records(worker, &composition.datastores)),
        )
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
    let mut deps = ExecutorDeps::for_server(
        composition.datastores.postgres.clone(),
        composition.database.service(),
        cache,
        composition.database.milestones(),
        Arc::new(composition.database.workspace_messaging()),
    )
    .with_clickhouse(composition.datastores.clickhouse.clone())
    .with_branding(branding)
    .with_env(composition.env.clone())
    .with_billing_enabled(crate::billing_enabled(&composition.env))
    .with_enterprise_edition(composition.edition.is_enterprise())
    .with_enterprise_features(enterprise_features)
    .with_installation_health(installation_health)
    .with_mail_service(mail_service)
    .with_on_call_policy_starter(Arc::new(
        FollowUpPaging::new(
            composition.datastores.postgres.clone(),
            composition.database.service(),
            RecordFeeds::new(
                DashboardUrl::from_env(&composition.env),
                Arc::new(composition.database.workspace_messaging()),
            ),
            composition.database.on_call_run_feed(),
        )
        .with_run_starter(composition.database.run_starter())
        .with_first_responder(composition.database.first_responder()),
    ))
    .with_trial_gate(composition.database.trial_gate())
    .with_auto_import_rules(Arc::new(
        ou_domain_core::network_import::rule_monitors::RuleMonitors::new(
            composition.datastores.postgres.clone(),
        ),
    ))
    // What a cloud connection's read reads of its cloud's metrics goes through the process's
    // own ingest (#14927), as what a probe collects (#18216).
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
        let ingest = AcceptedBatchRoutes::new(
            deps.clone(),
            composition.datastores.clickhouse.clone(),
            valkey,
        );
        deps = deps.with_accepted_batches(Arc::new(ingest));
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
    let public_note_approvals = PublicNoteAsks::from_executor_deps(&deps);
    deps = deps.with_public_note_approvals(Arc::new(public_note_approvals));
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

/// Runs `ServerAlerts:TellMasterAdmins` in-process when the queue tier has
/// stalled, under the lease that job takes itself; returns an error if the
/// job handler is missing so the dead-man's-switch timestamp is not falsely
/// stamped.
async fn run_standby_server_alerts(dictionary: &JobDictionary) -> Result<(), String> {
    let Some(handler) = dictionary.get_handler(SERVER_ALERTS_TELL_MASTER_ADMINS) else {
        return Err(format!(
            "{SERVER_ALERTS_TELL_MASTER_ADMINS} handler is not registered"
        ));
    };
    let ctx = WorkerJobContext::new(
        SERVER_ALERTS_TELL_MASTER_ADMINS,
        QueueName::Worker,
        json!({}),
        JobDeadline::with_timeout(SERVER_ALERTS_STANDBY_TIMEOUT),
    );
    match caught(handler.run(ctx)).await {
        Ok(ran) => ran.map_err(|err| err.to_string()),
        Err(panicked) => Err(panicked.to_string()),
    }
}

/// Why the background jobs did not start, for the boot step, which is
/// tried again.
fn not_started(error: WorkerError) -> String {
    format!("the background jobs cannot start: {error}")
}

/// Works `runtime`'s queues and schedules in a task of its own until
/// `shutdown` resolves, and then waits for what its jobs `left_at_work`. How
/// it ended is logged, and is the task's outcome.
pub fn drive(
    runtime: Arc<WorkerRuntime>,
    settings: DriverSettings,
    shutdown: impl Future<Output = ()> + Send + 'static,
    left_at_work: impl Future<Output = ()> + Send + 'static,
) -> JoinHandle<Result<WorkerRunReport, WorkerError>> {
    tokio::spawn(essential("The background jobs", async move {
        let outcome = runtime.run(settings, shutdown).await;
        log_how_they_stopped(&outcome);
        if outcome.is_ok() {
            left_at_work.await;
        }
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
                    .map_err(|e| HandlerError::caused_by(&e))?
            }
            "DataObservability:CheckDataProducts" => {
                check_all_products(&self.pool, &self.writer, retention, now)
                    .await
                    .map_err(|e| HandlerError::caused_by(&e))?
            }
            "DataObservability:CheckPipelineSchedules" => {
                let off = self
                    .server_products
                    .off_product_of_server_work_table("DataPipeline")
                    .await
                    .is_some();
                check_all_pipelines(&self.pool, &self.writer, retention, off, now)
                    .await
                    .map_err(|e| HandlerError::caused_by(&e))?
            }
            "DataObservability:CompareReconciliations" => {
                compare_all_reconciliations(&self.pool, &self.writer, retention, now)
                    .await
                    .map_err(|e| HandlerError::caused_by(&e))?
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
mod job_time_limits;

#[cfg(test)]
mod tests {
    use super::*;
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
    async fn standby_server_alerts_and_not_started_cover_missing_and_live_paths(
    ) -> Result<(), Box<dyn std::error::Error>> {
        crate::test_logged();
        let err_msg = not_started(WorkerError::Queue("down".into()));
        assert!(err_msg.contains("the background jobs cannot start"));

        let dict = JobDictionary::new();
        // Missing handler returns Err naming the unregistered handler.
        let missing = run_standby_server_alerts(&dict).await;
        let missing_err = missing
            .err()
            .ok_or("expected missing handler to return Err")?;
        assert!(missing_err.contains("handler is not registered"));
        assert!(!missing_err.contains("not ported"));

        let ran = Arc::new(AtomicUsize::new(0));
        dict.register_handler(
            SERVER_ALERTS_TELL_MASTER_ADMINS,
            Some(5_000),
            Arc::new(CountingHandler(Arc::clone(&ran))),
        );
        run_standby_server_alerts(&dict).await?;
        assert_eq!(ran.load(Ordering::SeqCst), 1);
        Ok(())
    }
}
