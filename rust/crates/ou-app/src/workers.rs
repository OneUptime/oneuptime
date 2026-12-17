//! The background jobs (`ou_workers`): Node's queue workers and cron jobs,
//! on Node's queues and schedules in PostgreSQL (#14114), as the Node app's
//! Workers feature set runs them on BullMQ.
//!
//! They start once the boot's steps are done, with the executors of the 351
//! core jobs but those `ou_workers::not_ported` says are not run (which are
//! neither scheduled nor taken, and are named in the start-up log and
//! `/api/runtime-info`), all 6 background queue consumers (`MarketingEvent`, `AuditLogWrite`,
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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_ai::code_fix::github_run_outcome_sweep::{self, GitHubRunOutcomeSweep};
use ou_ai::code_fix::pull_request_opener::CodeHosts;
use ou_ai::code_fix::pull_request_sync::{PullRequestSync, SYNC_PULL_REQUEST_STATES_JOB_NAME};
use ou_ai::{
    evaluate_adaptive_autonomy_policy, execute_queued_ai_run, ClickHouseQueryClient, ProjectLlm,
    QueuedRunServices,
};
use ou_base_api::{AuthResolver, PgAuthResolver};
use ou_cache::{CacheBackend, DistributedLock};
use ou_config::EnvSource;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::monitor_metric_retention::MonitorMetricRetention;
use ou_db_pg::server_products::{ProductKey, ServerProducts};
use ou_db_pg::PgService;
use ou_domain_core::network_parity::{
    process_auto_import_rules, process_queued_discovery_imports,
    recompute_due_network_site_rollups, reconcile_network_alert_policies,
    requeue_recurring_discovery_scans,
};
use ou_domain_incidents::escalation::TriggeredRecordKind;
use ou_domain_incidents::live_transcripts::PgTranscriptProvider;
use ou_domain_incidents::postmortem_drafts::PostmortemDrafter;
use ou_domain_incidents::record_on_call::schedule_on_call_policies_for_record;
use ou_domain_incidents::state::{
    CallSummaryStatus, IncidentVideoCallRecord, ProviderTranscriptResult, TranscriptProvider,
};
use ou_domain_platform::data_observability::bi_refresh_check::check_all_bi_refreshes;
use ou_domain_platform::data_observability::metric_rows::{
    MetricDefinition, MetricRowsWriter, MetricWriteError,
};
use ou_domain_platform::data_observability::pipeline_schedule_check::check_all_pipelines;
use ou_domain_platform::data_observability::product_check::check_all_products;
use ou_domain_platform::data_observability::reconciliation_compare::compare_all_reconciliations;
use ou_domain_platform::video_call_oauth::{LiveVideoCallOAuthProvider, VideoCallOAuthTokenStore};
use ou_frontend_host::acme::{
    AcmeOrderOptions, EnsureCertificateOutcome, DEFAULT_RENEWAL_LEAD_DAYS,
};
use ou_frontend_host::spa::ProductBrandingProvider;
use ou_jobs::EnqueueJob;
use ou_monitor::edge::KnownKeys;
use ou_monitor::evaluator::{CoreStatusWriter, PgMonitorEvaluator};
use ou_monitor::incoming_jobs::{CheckHeartbeat, IncomingRequestJob};
use ou_monitor::incoming_secrets::SecretGate;
use ou_monitor::ingest_jobs::{IngestJob, ProbeCheckJob};
use ou_monitor::monitor_keys::{KeySecrets, MonitorKeyColumn, MonitorKeys, PresentedKey};
use ou_monitor::network_device_stale::run_stale_poll_sweep;
use ou_monitor::network_device_walk::process_network_device_poll;
use ou_monitor::probe_behind::{register_probe_behind_executor, ProbeBehindExecutor};
use ou_monitor::receiving_coverage::ReceivingCoverage;
use ou_monitor::records::MonitorRecords;
use ou_monitor::snmp_trap_routing::process_snmp_trap;
use ou_monitor::telemetry_monitor::{
    register_probe_status_monitor_executor, register_server_monitor_executor,
    register_telemetry_monitor_evaluation, register_telemetry_monitor_executor,
    CheckServerOnlineStatusExecutor, IncomingEmailIngestJob, ProbeStatusMonitorEvaluator,
    ServerMonitorIngestJob, TelemetryMonitorEvaluator, TelemetryMonitorSweepExecutor,
};
use ou_notifications::slack::SlackClient;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use ou_notifications::video_calls::{
    fetch_google_meet_transcript_text, VideoCallProviderEndpoints,
};
use ou_notifications::workspace_messaging::{
    send_workspace_notification_summary, sync_microsoft_teams_reaction_notes,
    sync_workspace_user_group,
};
use ou_runbook::{PgRunbookServerState, PgRunbookStore, RunbookJobExecutor, ServerSecurityConfig};
use ou_runtime::StartupGate;
use ou_security::{CacheRateLimitStore, RateLimitStore};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::consumers::ai_investigation::{
    hand_back_ai_run, is_hand_back_allowed, AI_INVESTIGATION_HANDLER_NAME,
    RUN_AI_INVESTIGATION_JOB_NAME,
};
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
    RecordOnCallPolicyStarter, ValkeyRunRecorder, WorkerConfig, WorkerError, WorkerQueueBackend,
    WorkerRunReport, WorkerRuntime,
};
use ou_workflow::WorkflowJobExecutor;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::enterprise::EnterpriseBranding;
use crate::features::Composition;
use crate::{auth, core_domain, health};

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
/// not run, all 6 background queue consumers, `ou-monitor`'s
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
    let db_config = composition.database.config();
    let mut evaluator = PgMonitorEvaluator::new(
        pool.clone(),
        Arc::new(CoreStatusWriter::new(core_state)),
        MonitorRecords::new(pool.clone(), composition.database.service(), env),
        Arc::clone(&lock),
    )
    .with_clickhouse(composition.datastores.clickhouse.clone())
    .with_cache(Arc::clone(&cache));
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
    let incoming_email_online_executor = Arc::new(IncomingEmailOnlineStatusExecutor {
        pool: pool.clone(),
        evaluator: evaluator.clone(),
    });
    let network_device_stale_executor = Arc::new(NetworkDeviceStalePollsExecutor {
        pool: pool.clone(),
        evaluator: evaluator.clone(),
        receiving_coverage: ReceivingCoverage::new(pool.clone()),
        cache: Some(Arc::clone(&cache)),
    });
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

    let workflow_engine =
        crate::workflow::engine_with_env(&composition.datastores, &composition.database, env);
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

    let deps = executor_deps(composition, announces);
    let mut executors = DomainExecutorRegistry::ported_only();
    register_executors(&mut executors, &deps);
    ou_domain_incidents::register_executors(&mut executors, &deps);
    ou_domain_core::register_executors(&mut executors, &deps);
    ou_telemetry_jobs::register_executors(&mut executors, &deps);
    ou_domain_platform::register_executors(&mut executors, &deps);
    register_wave4_executors(
        &mut executors,
        pool.clone(),
        composition.database.service(),
        env.clone(),
    );
    executors.register_job(
        ADAPTIVE_AUTONOMY_JOB_NAME,
        Arc::new(AdaptiveAutonomyExecutor {
            pool: pool.clone(),
            cache: Arc::clone(&cache),
        }),
    );
    // The queue of OneUptime AI's runs, and what waits for its turn in it.
    let run_queue: Arc<dyn DomainJobExecutor> = Arc::new(AiRunQueueExecutor {
        pool: pool.clone(),
        project_llm: Arc::clone(&ai_service) as Arc<dyn ProjectLlm>,
        server_products: server_products.clone(),
        drafter: Arc::new(PostmortemDrafter::new(
            pool.clone(),
            composition.database.service(),
            Arc::clone(&ai_service) as Arc<dyn ProjectLlm>,
            crate::keys::encryption_secret(env),
        )),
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
                Some(Arc::clone(&cache)),
            )
            .with_project_llm(Arc::clone(&ai_service) as Arc<dyn ProjectLlm>),
        }),
    );
    executors.register_job(
        SYNC_PULL_REQUEST_STATES_JOB_NAME,
        Arc::new(SyncPullRequestStatesExecutor {
            sync: pull_request_sync(composition),
        }),
    );
    // A run started from GitHub is answered in its thread, as the OneUptime GitHub App.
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
                format!("{}/dashboard", composition.config.base_url()),
            ),
        }),
    );
    // The short-lived GitLab tokens code fixes push with are revoked on GitLab once their
    // run no longer needs them, through the repository's connection and the egress guard,
    // as the server reaches GitLab (private addresses kept out where it keeps them out).
    let mut egress_warnings = Vec::new();
    let block_private = crate::billing_enabled(env)
        || env.parse_switch(
            "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
            false,
            false,
            &mut egress_warnings,
        );
    for warning in &egress_warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    executors.register_job(
        ou_ai::code_fix::runner_token::REVOKE_MINTED_TOKENS_JOB_NAME,
        Arc::new(RevokeMintedTokensExecutor {
            code_hosts: ou_ai::code_fix::pull_request_opener::CodeHosts::guarded(
                composition.database.service(),
                block_private,
            ),
        }),
    );
    ou_monitor::incoming_jobs::register_executors(&mut executors, check_heartbeat);
    register_server_monitor_executor(&mut executors, server_monitor_executor);
    register_probe_behind_executor(
        &mut executors,
        Arc::new(ProbeBehindExecutor::new(
            pool.clone(),
            Arc::clone(&probe_status_evaluator),
        )),
    );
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
        server_products.clone(),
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
        composition.datastores.clickhouse.clone(),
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
    register_live_ai_investigation_consumer(
        &runtime,
        QueuedRunServices {
            pool: pool.clone(),
            clickhouse: crate::features::ai_clickhouse_query_client(
                env,
                composition.datastores.clickhouse.database(),
            ),
            project_llm: ai_service as Arc<dyn ProjectLlm>,
            run_limits: Arc::new(
                ou_ai::PgAiRunLimitsReader::new(pool.clone()).with_dashboard_url(Some(format!(
                    "{}/dashboard",
                    composition.config.base_url()
                ))),
            ),
            external_mcp: Some(crate::features::external_mcp_access(
                env,
                &composition.datastores,
                &composition.database,
            )),
        },
        Some(server_products),
    );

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
    // Recover any sleeping (`Waiting`) workflows persisted in PostgreSQL whose delayed
    // continuation was in legacy BullMQ or lost before cutover (#14396 Finding 2).
    if let Err(err) = requeue_waiting_workflows_on_boot(&pool, queue.as_ref()).await {
        tracing::warn!(error = %err, "failed to recover Waiting workflows on worker boot");
    }
    let max_queue_job_connections = env
        .get_non_empty("DATABASE_MAX_QUEUE_JOB_CONNECTIONS")
        .and_then(|raw| raw.trim().parse::<usize>().ok())
        .filter(|&count| count > 0)
        .unwrap_or_else(|| {
            // The jobs share the pool `DATABASE_MAX_OPEN_CONNECTIONS` sizes.
            ou_config::postgres_pool_size(
                env,
                crate::datastores::POSTGRES_POOL_SIZE,
                &mut Vec::new(),
            ) as usize
        });
    let settings = DriverSettings::for_shutdown_within(Duration::from_millis(
        composition.config.graceful_shutdown_timeout_ms,
    ))
    .with_max_concurrent_jobs(max_queue_job_connections.saturating_sub(2).max(1));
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
/// by, the server's environment, whether it bills its projects, and the
/// workspace engine that posts to records' channels. Cache generations are
/// announced through the active pub/sub backend where `announces`.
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
    // OneUptime Health's checks, as the Admin Dashboard makes them, for the
    // Workers' record of what they find (`InstanceHealth:RecordFindings`).
    let installation_health = Arc::new(ou_admin::server_health_evaluator(
        composition.datastores.postgres.clone(),
        &composition.env,
        composition.edition.is_enterprise(),
        Some(Arc::new(composition.datastores.clickhouse.clone())),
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
    .with_enterprise_edition(composition.edition.is_enterprise())
    .with_installation_health(installation_health)
    .with_mail_service(mail_service)
    .with_on_call_policy_starter(Arc::new(DomainRecordOnCallPolicyStarter(
        composition.datastores.postgres.clone(),
    )))
    .with_workspace_messaging(Arc::new(composition.database.workspace_messaging()));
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
    gate.wait_for_shutdown().await;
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
// #14463: Adaptive Autonomy Policy Executor & Live AIInvestigation Consumer
// ============================================================================

/// Catalog job name for Adaptive Autonomy evaluation (`#14463` Finding 7).
pub const ADAPTIVE_AUTONOMY_JOB_NAME: &str = "AI:EvaluateAdaptiveAutonomy";

const ADAPTIVE_AUTONOMY_LOOKBACK_DAYS: i64 = 30;
const ADAPTIVE_AUTONOMY_COOLDOWN_TTL: Duration = Duration::from_secs(24 * 60 * 60);

fn adaptive_autonomy_cooldown_key(rule_id: Uuid) -> String {
    format!("adaptive-autonomy:last-demoted:{rule_id}")
}

/// Evaluates all enabled `FullAuto` `AutoRemediationRule` rows against Node's
/// `AdaptiveAutonomyPolicy` (`>= 5` settled runs in the last 30 days, `< 60%`
/// verified, and 24-hour demotion cooldown) via
/// [`ou_ai::evaluate_adaptive_autonomy_policy`] (`#14463` Finding 7).
pub async fn run_adaptive_autonomy_evaluation(
    pool: &PgPool,
    cache: &dyn CacheBackend,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let cutoff = now - ChronoDuration::days(ADAPTIVE_AUTONOMY_LOOKBACK_DAYS);
    let rows = sqlx::query(
        r#"SELECT r."_id",
                  COUNT(*) FILTER (WHERE s."verificationStatus" = 'Verified')::bigint AS "verifiedCount",
                  COUNT(*) FILTER (WHERE s."verificationStatus" = 'Failed')::bigint AS "failedCount"
           FROM "AutoRemediationRule" AS r
           INNER JOIN "AutoRemediationSuggestion" AS s
             ON s."autoRemediationRuleId" = r."_id"
            AND s."deletedAt" IS NULL
            AND s."createdAt" >= $1
            AND s."verificationStatus" IN ('Verified', 'Failed')
           WHERE r."deletedAt" IS NULL
             AND COALESCE(r."isEnabled", TRUE) = TRUE
             AND r."executionMode" = 'FullAuto'
           GROUP BY r."_id""#,
    )
    .bind(cutoff)
    .fetch_all(pool)
    .await
    .map_err(|e| HandlerError::Failed(e.to_string()))?;

    let mut demoted = 0u64;
    for row in rows {
        if deadline.has_passed() {
            break;
        }
        let rule_id: Uuid = row
            .try_get("_id")
            .map_err(|e| HandlerError::Failed(e.to_string()))?;
        let verified_raw: i64 = row.try_get("verifiedCount").unwrap_or(0);
        let failed_raw: i64 = row.try_get("failedCount").unwrap_or(0);
        let verified = u64::try_from(verified_raw.max(0)).unwrap_or(0);
        let failed = u64::try_from(failed_raw.max(0)).unwrap_or(0);

        let cooldown_key = adaptive_autonomy_cooldown_key(rule_id);
        let last_demoted_at = cache
            .get(&cooldown_key)
            .await
            .ok()
            .flatten()
            .and_then(|ts| DateTime::parse_from_rfc3339(&ts).ok())
            .map(|dt| dt.with_timezone(&Utc));

        let eval = evaluate_adaptive_autonomy_policy(verified, failed, last_demoted_at, now);
        if !eval.should_demote {
            continue;
        }

        let updated = sqlx::query(
            r#"UPDATE "AutoRemediationRule"
               SET "executionMode" = 'Suggest',
                   "updatedAt" = $2,
                   "version" = "version" + 1
               WHERE "_id" = $1
                 AND "executionMode" = 'FullAuto'
                 AND "deletedAt" IS NULL"#,
        )
        .bind(rule_id)
        .bind(now)
        .execute(pool)
        .await
        .map_err(|e| HandlerError::Failed(e.to_string()))?;

        if updated.rows_affected() > 0 {
            let _ = cache
                .set(
                    &cooldown_key,
                    now.to_rfc3339(),
                    ADAPTIVE_AUTONOMY_COOLDOWN_TTL,
                )
                .await;
            tracing::info!(
                %rule_id,
                settled = eval.settled_count,
                verified = eval.verified_count,
                reason = %eval.reason,
                "Adaptive autonomy demoted FullAuto rule to Suggest"
            );
            demoted = demoted.saturating_add(1);
        }
    }

    Ok(demoted)
}

/// `AIAgent:ReportGitHubRunOutcomes`: each finished run started from GitHub answered in its
/// thread (`ou_ai::code_fix::github_run_outcome_sweep`). A run it could not answer is
/// counted as a failure of the tick and left to the next one.
#[derive(Debug)]
struct GitHubRunOutcomesExecutor {
    sweep: GitHubRunOutcomeSweep,
}

#[async_trait]
impl DomainJobExecutor for GitHubRunOutcomesExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let deadline = ctx.deadline.clone();
        let keep_going = move || !deadline.has_passed();
        let report = self
            .sweep
            .sweep_once(Utc::now(), &keep_going)
            .await
            .map_err(|error| {
                HandlerError::Failed(format!(
                    "The GitHub runs owed an answer could not be read: {error}"
                ))
            })?;
        if report.failed > 0 {
            ctx.report.partial(
                "GitHub runs",
                report.failed,
                report.handled() - report.failed,
                report.first_error.clone(),
            );
        }
        Ok(JobExecutionResult {
            records_processed: report.handled(),
            summary: format!("{}: {}", spec.name, report.summary()),
        })
    }
}

/// `AIAgent:RevokeMintedRepositoryTokens`: every token GitLab made for a code fix's run
/// that the run no longer needs - it ended, went back to the queue, passed to another
/// worker, or is gone - revoked on GitLab, and marked revoked only when GitLab confirmed
/// (`ou_code_host::minted_tokens`). A token GitLab did not revoke is asked about again a
/// few minutes later.
#[derive(Debug)]
struct RevokeMintedTokensExecutor {
    code_hosts: ou_ai::code_fix::pull_request_opener::CodeHosts,
}

#[async_trait]
impl DomainJobExecutor for RevokeMintedTokensExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        _ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let revoked = self
            .code_hosts
            .minted_tokens()
            .try_revoke_ended(Utc::now())
            .await
            .map_err(|error| {
                HandlerError::Failed(format!(
                    "The tokens code fixes were handed could not be read: {error}"
                ))
            })?;
        Ok(JobExecutionResult {
            records_processed: u64::try_from(revoked).unwrap_or(u64::MAX),
            summary: format!("{}: {revoked} token(s) revoked or found ended", spec.name),
        })
    }
}

#[derive(Clone)]
struct AdaptiveAutonomyExecutor {
    pool: PgPool,
    cache: Arc<dyn CacheBackend>,
}

impl std::fmt::Debug for AdaptiveAutonomyExecutor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdaptiveAutonomyExecutor")
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl DomainJobExecutor for AdaptiveAutonomyExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let demoted = run_adaptive_autonomy_evaluation(
            &self.pool,
            self.cache.as_ref(),
            &ctx.deadline,
            Utc::now(),
        )
        .await?;
        Ok(JobExecutionResult {
            records_processed: demoted,
            summary: format!("{}: demoted {demoted} FullAuto rule(s)", spec.name),
        })
    }
}

/// The jobs of the queue of OneUptime AI's runs (#14466).
const AI_RUN_QUEUE_JOBS: [&str; 4] = [
    "AIChat:InvestigateAfterDailyLimitReset",
    "AIChat:InvestigateAfterRuleWait",
    "AIChat:ProcessQueuedInvestigations",
    "AIChat:TimeoutStuckRuns",
];

/// The queue of OneUptime AI's runs, every minute: due runs are sent to the workers and late
/// ones expire, runs whose server or Runner went silent are tried again or ended, and the
/// records that waited - for an AI rule's wait, or for the project's daily limit - are
/// investigated after the checks a new one gets (`ou_ai::run_queue`,
/// `ou_ai::investigation_start`). The postmortem drafts resolved incidents wait for are
/// written beside it.
#[derive(Debug)]
struct AiRunQueueExecutor {
    pool: PgPool,
    project_llm: Arc<dyn ProjectLlm>,
    server_products: ServerProducts,
    drafter: Arc<PostmortemDrafter>,
    /// Whether this server is writing drafts now.
    is_drafting: Arc<AtomicBool>,
}

impl AiRunQueueExecutor {
    /// Writes the postmortem drafts that are due, without keeping the queue waiting for the
    /// model: one batch at a time on this server, and each draft by one server.
    async fn write_postmortem_drafts(&self) {
        let is_off = self
            .server_products
            .off_reason_of_server_work(ProductKey::Incidents)
            .await
            .is_some();
        if is_off || self.is_drafting.swap(true, Ordering::SeqCst) {
            return;
        }
        let drafter = Arc::clone(&self.drafter);
        let is_drafting = Arc::clone(&self.is_drafting);
        tokio::spawn(async move {
            if let Err(error) = drafter.write_wanted().await {
                tracing::error!("AI: could not write the postmortem drafts: {error}");
            }
            is_drafting.store(false, Ordering::SeqCst);
        });
    }
}

#[async_trait]
impl DomainJobExecutor for AiRunQueueExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        _ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let starter = ou_ai::InvestigationStarter {
            pool: &self.pool,
            project_llm: Some(self.project_llm.as_ref()),
            server_products: Some(&self.server_products),
        };
        let done = match spec.name {
            "AIChat:TimeoutStuckRuns" => {
                let now = Utc::now();
                let silent_since =
                    now - ChronoDuration::minutes(ou_ai::run_queue::HEARTBEAT_TIMEOUT_MINUTES);
                // A code fix's Runner settles on its own terms: a branch may be pushed.
                let code_fixes = ou_workers::executors::code_fix_queue::settle_stale_runs(
                    &self.pool,
                    now,
                    silent_since,
                )
                .await?;
                ou_ai::settle_stale_runs(&self.pool)
                    .await
                    .map(|settled| settled + code_fixes)
            }
            "AIChat:ProcessQueuedInvestigations" => {
                self.write_postmortem_drafts().await;
                ou_ai::process_queued_runs(&self.pool).await
            }
            "AIChat:InvestigateAfterRuleWait" => ou_ai::end_rule_waits(&starter).await,
            "AIChat:InvestigateAfterDailyLimitReset" => {
                ou_ai::catch_up_after_daily_limit(&starter).await
            }
            other => Err(format!("{other} is no job of the AI run queue.")),
        }
        .map_err(HandlerError::Failed)?;
        Ok(JobExecutionResult {
            records_processed: done,
            summary: format!("{}: {done} record(s)", spec.name),
        })
    }
}

/// Catalog job name of AI Insights' scan (#14466 finding 6).
pub const AI_INSIGHT_SCAN_JOB_NAME: &str = "AIInsight:ScanForInsights";

/// How near its deadline the scan starts no further project (Node's
/// `INSIGHT_SCAN_START_RESERVE_IN_MS`).
const AI_INSIGHT_SCAN_START_RESERVE_MS: u64 = 2 * 60 * 1000;

/// `AIInsight:ScanForInsights`: AI Insights' scan (`ou_ai::insight_scan`), in place of
/// `ou-workers`', which cannot reach `ou-ai`.
#[derive(Debug, Clone)]
pub struct AiInsightScanExecutor {
    /// The scan.
    pub scanner: ou_ai::insight_scan::InsightScanner,
}

#[async_trait]
impl DomainJobExecutor for AiInsightScanExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let deadline = ctx.deadline.clone();
        let out_of_time = move || {
            deadline.has_passed()
                || deadline
                    .remaining_ms(Utc::now())
                    .is_some_and(|remaining| remaining < AI_INSIGHT_SCAN_START_RESERVE_MS)
        };
        let summary = self.scanner.scan_all_projects(&out_of_time).await;
        let text = match &summary.skipped {
            Some(reason) => format!("{}: nothing scanned: {reason}", spec.name),
            None => format!(
                "{}: scanned {} projects{}; created {}, refreshed {}, routed {}, triages started {}, suppressed {}, dropped by the cap {}",
                spec.name,
                summary.projects_scanned,
                if summary.stopped_early {
                    " (out of time, the next run carries on)"
                } else {
                    ""
                },
                summary.created,
                summary.refreshed,
                summary.routed,
                summary.triages,
                summary.suppressed,
                summary.dropped_by_cap
            ),
        };
        Ok(JobExecutionResult {
            records_processed: summary.created + summary.refreshed,
            summary: text,
        })
    }
}

/// What `AIAgent:SyncPullRequestStates` reads OneUptime AI's pull requests with (#14464):
/// GitHub's as the server's GitHub App, when one is configured (`GITHUB_APP_ID`,
/// `GITHUB_APP_PRIVATE_KEY`); GitLab's, Forgejo's and Gitea's through each repository's
/// connection, behind the egress guard the code fixes' pull requests are opened through.
fn pull_request_sync(composition: &Composition) -> PullRequestSync {
    let env = &composition.env;
    let mut warnings = Vec::new();
    let block_private = crate::features::code_hosts_block_private_addresses(env, &mut warnings);
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    let mut sync = PullRequestSync::new(
        composition.datastores.postgres.clone(),
        composition.database.service(),
    )
    .with_code_hosts(CodeHosts::guarded(
        composition.database.service(),
        block_private,
    ));
    if let Some(github_app) = ou_ai::GitHubApp::from_settings(
        env.get_non_empty("GITHUB_APP_ID").as_deref(),
        env.get_non_empty("GITHUB_APP_PRIVATE_KEY").as_deref(),
    ) {
        sync = sync.with_github_app(Arc::new(github_app));
    }
    sync
}

/// `AIAgent:SyncPullRequestStates`: OneUptime AI's pull requests followed on their hosts
/// until they are merged or closed ([`ou_ai::code_fix::pull_request_sync`]).
#[derive(Debug)]
struct SyncPullRequestStatesExecutor {
    sync: PullRequestSync,
}

#[async_trait]
impl DomainJobExecutor for SyncPullRequestStatesExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let report = self
            .sync
            .run(&|| ctx.deadline.has_passed())
            .await
            .map_err(|error| HandlerError::Failed(error.to_string()))?;
        Ok(JobExecutionResult {
            records_processed: u64::try_from(report.read).unwrap_or(u64::MAX),
            summary: report.summary(),
        })
    }
}

/// Registers the live `ou-ai`-backed `AIInvestigation` / `RunAIInvestigation`
/// queue consumer on `runtime.dictionary()`, overriding `ou-workers`'s
/// placeholder stub while preserving atomic claim, subject-lane exclusion,
/// graceful shutdown hand-back, and `securityCaseId` dispatch (`#14463` Finding 1).
pub fn register_live_ai_investigation_consumer(
    runtime: &WorkerRuntime,
    services: QueuedRunServices,
    server_products: Option<ServerProducts>,
) {
    let ai_timeout = u64::try_from(
        QueueName::AIInvestigation
            .policy()
            .lock_duration
            .as_millis(),
    )
    .ok();
    let consumer: Arc<dyn WorkerJobHandler> = Arc::new(LiveAiInvestigationConsumer {
        pool: services.pool.clone(),
        services,
        server_products,
        shutdown_begun: runtime.shutdown_begun(),
    });
    let dict = runtime.dictionary();
    dict.register_handler(
        AI_INVESTIGATION_HANDLER_NAME,
        ai_timeout,
        Arc::clone(&consumer),
    );
    dict.register_handler(RUN_AI_INVESTIGATION_JOB_NAME, ai_timeout, consumer);
    runtime.also_work(QueueName::AIInvestigation);
}

struct LiveAiInvestigationConsumer {
    pool: PgPool,
    /// What a run works with: every model call through the project's AI service (#14462), its
    /// project's limits per run and its own MCP servers (#14466).
    services: QueuedRunServices,
    /// The products switched off on this server: a run that works on one waits.
    server_products: Option<ServerProducts>,
    shutdown_begun: watch::Receiver<bool>,
}

impl std::fmt::Debug for LiveAiInvestigationConsumer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveAiInvestigationConsumer")
            .field("has_clickhouse", &self.services.clickhouse.is_some())
            .finish_non_exhaustive()
    }
}

fn unwrap_ai_job_data(payload: &Value) -> &Value {
    if payload.get("jobName").is_some() {
        if let Some(inner) = payload.get("data").filter(|v| v.is_object()) {
            return inner;
        }
    }
    payload
}

async fn has_active_ai_subject_lane_run(
    pool: &PgPool,
    exclude_run_id: Uuid,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
    security_case_id: Option<Uuid>,
    insight_id: Option<Uuid>,
) -> Result<bool, HandlerError> {
    if incident_id.is_none()
        && alert_id.is_none()
        && security_case_id.is_none()
        && insight_id.is_none()
    {
        return Ok(false);
    }

    let active: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(
               SELECT 1
               FROM "AIRun"
               WHERE "deletedAt" IS NULL
                 AND "_id" <> $1
                 AND "status" = 'Running'
                 AND (
                     ($2::uuid IS NOT NULL AND "triggeredByIncidentId" = $2)
                     OR ($3::uuid IS NOT NULL AND "triggeredByAlertId" = $3)
                     OR ($4::uuid IS NOT NULL AND "triggeredBySecurityCaseId" = $4)
                     OR ($5::uuid IS NOT NULL AND "triggeredByAiInsightId" = $5)
                 )
           )"#,
    )
    .bind(exclude_run_id)
    .bind(incident_id)
    .bind(alert_id)
    .bind(security_case_id)
    .bind(insight_id)
    .fetch_one(pool)
    .await
    .map_err(|e| HandlerError::Failed(e.to_string()))?;
    Ok(active)
}

#[async_trait]
impl WorkerJobHandler for LiveAiInvestigationConsumer {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let data = unwrap_ai_job_data(&ctx.payload);
        let run_id = data
            .get("runId")
            .or_else(|| data.get("aiRunId"))
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok());
        let security_case_id = data
            .get("securityCaseId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok());
        let project_id_hint = data
            .get("projectId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok());

        if run_id.is_none() && security_case_id.is_none() {
            tracing::error!(
                "AI: dropping an AIInvestigation job that names neither runId nor securityCaseId."
            );
            return Ok(());
        }

        // A worker already shutting down claims nothing so another replica takes it.
        if *self.shutdown_begun.borrow() {
            return Ok(());
        }

        if let Some(rid) = run_id {
            let Some(queued) = ou_ai::QueuedAiRun::load(&self.pool, rid)
                .await
                .map_err(|e| HandlerError::Failed(e.to_string()))?
            else {
                return Ok(());
            };

            if has_active_ai_subject_lane_run(
                &self.pool,
                rid,
                queued.incident_id,
                queued.alert_id,
                queued.security_case_id.or(security_case_id),
                queued.insight_id,
            )
            .await?
            {
                tracing::debug!(
                    %rid,
                    "AI: leaving run Queued because another run is already Running on its subject lane"
                );
                return Ok(());
            }

            // The claim gates (#14466): a product switched off on the server, the lane's cap on
            // runs at once, the lane's daily budget and the project's own daily AI limit. A run
            // that must wait stays Queued; the poller sends it again, and expires what never
            // fits.
            match ou_ai::queued_run_must_wait(
                &self.pool,
                self.server_products.as_ref(),
                self.services.project_llm.as_ref(),
                &queued,
            )
            .await
            {
                Ok(None) => {}
                Ok(Some(reason)) => {
                    tracing::debug!(%rid, %reason, "AI: leaving run Queued");
                    return Ok(());
                }
                Err(error) => {
                    tracing::error!(%rid, %error, "AI: leaving run Queued: its claim gates could not be read");
                    return Ok(());
                }
            }

            // Atomic conditional claim: Queued -> Running.
            let now = Utc::now();
            let claimed = sqlx::query(
                r#"UPDATE "AIRun"
                   SET "status" = 'Running',
                       "startedAt" = COALESCE("startedAt", $2),
                       "lastHeartbeatAt" = $2,
                       "attemptCount" = COALESCE("attemptCount", 0) + 1,
                       "updatedAt" = $2
                   WHERE "_id" = $1
                     AND "status" = 'Queued'
                     AND "deletedAt" IS NULL
                   RETURNING "attemptCount", "runType", "projectId""#,
            )
            .bind(rid)
            .bind(now)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| HandlerError::Failed(e.to_string()))?;

            let Some(claimed) = claimed else {
                return Ok(());
            };
            let attempt: i32 = claimed
                .try_get("attemptCount")
                .map_err(|e| HandlerError::Failed(e.to_string()))?;
            let run_type: String = claimed
                .try_get("runType")
                .map_err(|e| HandlerError::Failed(e.to_string()))?;
            let project_id: Uuid = claimed
                .try_get("projectId")
                .map_err(|e| HandlerError::Failed(e.to_string()))?;

            if *self.shutdown_begun.borrow() {
                let _ = hand_back_ai_run(&self.pool, rid, attempt, &run_type).await?;
                return Ok(());
            }

            // Preserve cooperative pause point for graceful shutdown hand-back tests.
            if data
                .get("holdUntilShutdown")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                let _ = sqlx::query(
                    r#"INSERT INTO "AIRunEvent"
                       ("_id", "version", "projectId", "aiRunId", "eventType")
                       VALUES ($1, 1, $2, $3, 'RunStarted')"#,
                )
                .bind(Uuid::new_v4())
                .bind(project_id)
                .bind(rid)
                .execute(&self.pool)
                .await;
                let mut rx = self.shutdown_begun.clone();
                let _ = rx.wait_for(|shutting_down| *shutting_down).await;
                let _ = hand_back_ai_run(&self.pool, rid, attempt, &run_type).await?;
                return Ok(());
            }

            if is_hand_back_allowed(&run_type) {
                let mut shutdown_rx = self.shutdown_begun.clone();
                let wait_shutdown = async move {
                    let _ = shutdown_rx.wait_for(|shutting_down| *shutting_down).await;
                };
                let interrupted_by_shutdown = tokio::select! {
                    res = execute_queued_ai_run(
                        &self.services,
                        Some(rid),
                        security_case_id,
                        project_id_hint,
                    ) => {
                        if let Err(err) = res {
                            tracing::warn!(%rid, error = %err, "AIInvestigation execution failed");
                        }
                        false
                    }
                    () = wait_shutdown => true,
                };
                if interrupted_by_shutdown {
                    let _ = hand_back_ai_run(&self.pool, rid, attempt, &run_type).await?;
                }
            } else if let Err(err) =
                execute_queued_ai_run(&self.services, Some(rid), security_case_id, project_id_hint)
                    .await
            {
                tracing::warn!(%rid, error = %err, "AIInvestigation execution failed");
            }
            return Ok(());
        }

        // SecurityCaseResponse path (`securityCaseId` without a pre-existing `AIRun`).
        if let Some(sc_id) = security_case_id {
            if has_active_ai_subject_lane_run(
                &self.pool,
                Uuid::nil(),
                None,
                None,
                Some(sc_id),
                None,
            )
            .await?
            {
                tracing::debug!(
                    %sc_id,
                    "AI: skipping SecurityCaseResponse because another run is already Running for this security case"
                );
                return Ok(());
            }
            if let Err(err) =
                execute_queued_ai_run(&self.services, None, Some(sc_id), project_id_hint).await
            {
                tracing::warn!(%sc_id, error = %err, "SecurityCaseResponse AIInvestigation execution failed");
            }
        }
        Ok(())
    }
}

// ============================================================================
// #14141, #14020 & #14428: Real ou-monitor sweep executors & raw monitor-ingest consumers
// ============================================================================

const MONITOR_SWEEP_BATCH: i64 = 500;
const INCOMING_EMAIL_STALE_CHECK_STAMP_SECS: i64 = 300;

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

/// Real `NetworkDeviceMonitor:CheckStalePolls` sweep backed by
/// [`ou_monitor::network_device_stale::run_stale_poll_sweep`] (`#14428`).
#[derive(Clone)]
struct NetworkDeviceStalePollsExecutor {
    pool: PgPool,
    evaluator: PgMonitorEvaluator,
    receiving_coverage: ReceivingCoverage,
    cache: Option<Arc<dyn CacheBackend>>,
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
        let remaining_secs = ctx
            .deadline
            .remaining_ms(now)
            .map(|ms| (ms / 1000).max(1))
            .unwrap_or(300);
        let summary = run_stale_poll_sweep(
            &self.pool,
            &self.evaluator,
            &self.receiving_coverage,
            self.cache.as_deref(),
            now,
            remaining_secs,
        )
        .await
        .map_err(|e| HandlerError::Failed(e.to_string()))?;

        Ok(JobExecutionResult {
            records_processed: u64::try_from(summary.monitors_evaluated).unwrap_or(u64::MAX),
            summary: format!(
                "{}: checked {} device(s), waiting={}, deduplicated={}, evaluated {} monitor(s)",
                spec.name,
                summary.devices_checked,
                summary.waiting_for_probe,
                summary.deduplicated,
                summary.monitors_evaluated,
            ),
        })
    }
}

/// Registers all 6 `ou-monitor`-backed raw ingest queue consumers under `QueueName::MonitorIngest`:
/// `server-monitor-ingest`, `incoming-email`, `probe-monitor-test`, `probe-snmp-trap`,
/// `probe-network-device-poll`, and `probe-network-device-poll-batch` (`#14020`, `#14428`).
#[allow(clippy::too_many_arguments)]
fn register_monitor_raw_ingest_consumers(
    runtime: &WorkerRuntime,
    pool: PgPool,
    clickhouse: ClickHouseClient,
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

    let monitor_test_handler: Arc<dyn WorkerJobHandler> = Arc::new(ProbeMonitorTestConsumer {
        pool: pool.clone(),
        evaluator: evaluator.clone(),
    });
    dict.register_handler("probe-monitor-test", timeout_ms, monitor_test_handler);
    runtime.also_work_raw_queue(
        "probe-monitor-test",
        QueueName::MonitorIngest,
        "probe-monitor-test",
    );

    let snmp_trap_handler: Arc<dyn WorkerJobHandler> = Arc::new(ProbeSnmpTrapConsumer {
        pool: pool.clone(),
        clickhouse: clickhouse.clone(),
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
        clickhouse: clickhouse.clone(),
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
            clickhouse,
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

        let mut payload = json!({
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
        if let Some(obj) = payload.as_object_mut() {
            for field in ["emailHeaders", "attachments", "emailBodyHtml"] {
                if let Some(value) = data.get(field).filter(|v| !v.is_null()) {
                    obj.insert(field.to_string(), value.clone());
                }
            }
        }
        let presented = presented_secret.as_deref().map(|key| PresentedKey {
            column: MonitorKeyColumn::IncomingEmail,
            key,
            secrets: &self.key_secrets,
        });
        self.evaluator
            .evaluate_incoming_email(&payload, presented, now)
            .await
            .map_err(|err| {
                tracing::warn!(%monitor_id, error = %err, "raw incoming-email evaluation failed");
                HandlerError::Failed(format!("raw incoming-email evaluation failed: {err}"))
            })?;
        Ok(())
    }
}

struct ProbeMonitorTestConsumer {
    pool: PgPool,
    evaluator: PgMonitorEvaluator,
}

impl std::fmt::Debug for ProbeMonitorTestConsumer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProbeMonitorTestConsumer")
            .finish_non_exhaustive()
    }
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
        let now = Utc::now();
        let payload = body.get("payload").unwrap_or(body);
        let mut response = payload
            .get("probeMonitorResponse")
            .cloned()
            .unwrap_or_else(|| payload.clone());
        if let Some(obj) = response.as_object_mut() {
            obj.remove("probeKey");
            obj.entry("monitoredAt".to_string())
                .or_insert_with(|| json!(now.to_rfc3339()));
        }
        let step_id = response
            .get("monitorStepId")
            .and_then(Value::as_str)
            .unwrap_or("default")
            .to_string();

        if let Some(test_row) = sqlx::query(
            r#"SELECT "projectId", "monitorId", "monitorType", "monitorSteps"
               FROM "MonitorTest"
               WHERE "_id" = $1
                 AND "probeId" = $2
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(test_id)
        .bind(probe_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| HandlerError::Failed(e.to_string()))?
        {
            let project_id: Option<Uuid> = test_row.try_get("projectId").ok();
            let monitor_id: Option<Uuid> = test_row.try_get("monitorId").ok().flatten();
            let monitor_type: Option<String> = test_row.try_get("monitorType").ok().flatten();
            let monitor_steps: Option<Value> = test_row.try_get("monitorSteps").ok().flatten();
            if let (Some(project_id), Some(monitor_type), Some(monitor_steps)) = (
                project_id,
                monitor_type.filter(|t| !t.trim().is_empty()),
                monitor_steps.filter(|s| !s.is_null()),
            ) {
                match self
                    .evaluator
                    .evaluate_monitor_test_response(
                        project_id,
                        monitor_id.unwrap_or(test_id),
                        &monitor_type,
                        &monitor_steps,
                        Some(&step_id),
                        &response,
                        now,
                    )
                    .await
                {
                    Ok(eval) => {
                        if let (Some(resp_obj), Some(eval_obj)) =
                            (response.as_object_mut(), eval.as_object())
                        {
                            for key in [
                                "criteriaMetId",
                                "rootCause",
                                "monitorStatusId",
                                "perSeriesMode",
                                "evaluationSummary",
                            ] {
                                if let Some(val) = eval_obj.get(key) {
                                    resp_obj.insert(key.to_string(), val.clone());
                                }
                            }
                        }
                    }
                    Err(err) => {
                        tracing::warn!(
                            %test_id,
                            error = %err,
                            "MonitorTest criteria evaluation failed; persisting raw probe response"
                        );
                    }
                }
            }
        }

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
    clickhouse: ClickHouseClient,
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
        process_snmp_trap(
            &self.pool,
            Some(&self.clickhouse),
            &self.evaluator,
            probe_id,
            trap.clone(),
        )
        .await
        .map_err(|e| HandlerError::Failed(e.to_string()))?;
        Ok(())
    }
}

struct ProbeNetworkDevicePollConsumer {
    pool: PgPool,
    clickhouse: ClickHouseClient,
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
        let received_at = Utc::now();
        if self.is_batch {
            if let Some(items) = body.get("responses").and_then(Value::as_array) {
                for item in items {
                    process_network_device_poll(
                        &self.pool,
                        Some(&self.clickhouse),
                        &self.evaluator,
                        probe_id,
                        item.clone(),
                        received_at,
                        None,
                    )
                    .await
                    .map_err(|e| HandlerError::Failed(e.to_string()))?;
                }
            }
            return Ok(());
        }
        let report = body.get("payload").unwrap_or(body);
        process_network_device_poll(
            &self.pool,
            Some(&self.clickhouse),
            &self.evaluator,
            probe_id,
            report.clone(),
            received_at,
            None,
        )
        .await
        .map_err(|e| HandlerError::Failed(e.to_string()))?;
        Ok(())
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

/// Scans PostgreSQL for sleeping `WorkflowLog` rows (`workflowStatus = 'Waiting'`)
/// that carry persisted `resumeData` but have no active `Workflow:Run` job on
/// `QueueName::Workflow` (for example after a Node BullMQ → Rust cutover or crash)
/// and idempotently enqueues delayed continuation jobs at `resumeAt` (`#14396`).
pub async fn requeue_waiting_workflows_on_boot(
    pool: &PgPool,
    queue: &PgQueueBackend,
) -> Result<u64, String> {
    let rows = sqlx::query(
        r#"SELECT wl."_id", wl."workflowId", wl."resumeAt"
           FROM "WorkflowLog" AS wl
           WHERE wl."deletedAt" IS NULL
             AND wl."workflowStatus" = 'Waiting'
             AND wl."resumeData" IS NOT NULL
             AND NOT EXISTS (
                 SELECT 1 FROM ou_jobs AS j
                 WHERE j.queue = 'Workflow'
                   AND j.status IN ('queued', 'running')
                   AND (
                       j.payload->'data'->>'workflowLogId' = wl."_id"::text
                       OR j.payload->>'workflowLogId' = wl."_id"::text
                   )
             )
           ORDER BY wl."resumeAt" ASC NULLS FIRST
           LIMIT 5000"#,
    )
    .fetch_all(pool)
    .await
    .map_err(|err| format!("querying Waiting workflows on boot: {err}"))?;

    let now = Utc::now();
    let mut enqueued = 0u64;
    for row in rows {
        let log_id: Uuid = row
            .try_get("_id")
            .map_err(|err| format!("reading WorkflowLog._id: {err}"))?;
        let workflow_id: Uuid = row
            .try_get("workflowId")
            .map_err(|err| format!("reading WorkflowLog.workflowId: {err}"))?;
        let resume_at: Option<DateTime<Utc>> = row.try_get("resumeAt").ok().flatten();
        let delay = resume_at
            .and_then(|at| (at - now).to_std().ok())
            .unwrap_or(Duration::ZERO);
        let payload = json!({
            "jobName": "Workflow:Run",
            "data": {
                "workflowId": workflow_id.to_string(),
                "workflowLogId": log_id.to_string(),
            }
        });
        let mut job = EnqueueJob::new(QueueName::Workflow.as_str(), payload);
        job.idempotency_key = Some(format!("boot-resume-{log_id}"));
        job.delay = delay;
        if queue
            .enqueue(&job)
            .await
            .map_err(|err| format!("enqueuing boot resume for WorkflowLog {log_id}: {err}"))?
            .is_some()
        {
            enqueued += 1;
        }
    }
    if enqueued > 0 {
        tracing::info!(
            enqueued,
            "recovered sleeping (Waiting) workflows into PostgreSQL Workflow queue on boot"
        );
    }
    Ok(enqueued)
}

/// Registers Wave 4 live domain job executors overriding base placeholders on
/// `executors` (network parity sweeps, workspace messaging summaries/groups/reactions,
/// video-call OAuth keepalive + transcript polling, and ACME SSL issuance/renewal).
fn register_wave4_executors(
    executors: &mut DomainExecutorRegistry,
    pool: PgPool,
    service: Arc<PgService>,
    env: EnvSource,
) {
    // 1. Network parity jobs (#14429)
    let network_executor: Arc<dyn DomainJobExecutor> =
        Arc::new(NetworkParityJobExecutor { pool: pool.clone() });
    for job_name in [
        "NetworkAlertPolicy:ReconcilePolicies",
        "NetworkSite:RecomputeDueRollups",
        "NetworkDeviceDiscovery:RequeueRecurringScans",
        "NetworkDeviceDiscovery:RunDiscoveryImports",
        "NetworkDeviceDiscovery:ProcessAutoImportRules",
    ] {
        executors.register_job(job_name, Arc::clone(&network_executor));
    }

    // 2. Workspace messaging summary, user-group sync, and Teams reaction notes (#14450)
    let teams_cloud =
        MicrosoftTeamsCloud::parse(env.get_non_empty("MICROSOFT_TEAMS_CLOUD").as_deref())
            .unwrap_or(MicrosoftTeamsCloud::Commercial);
    let workspace_executor: Arc<dyn DomainJobExecutor> = Arc::new(WorkspaceMessagingJobExecutor {
        pool: pool.clone(),
        service,
        slack: SlackClient::default(),
        teams: MicrosoftTeamsClient::new(teams_cloud, true),
    });
    for job_name in [
        "WorkspaceNotificationSummary:SendSummary",
        "WorkspaceUserGroup:SyncUserGroups",
        "MicrosoftTeams:SyncReactionNotes",
    ] {
        executors.register_job(job_name, Arc::clone(&workspace_executor));
    }

    // 3. Video call OAuth keepalive & incident transcript polling (#14449)
    let video_call_executor: Arc<dyn DomainJobExecutor> = Arc::new(VideoCallJobExecutor {
        pool: pool.clone(),
        env: env.clone(),
    });
    for job_name in [
        "VideoCall:KeepVideoCallSignInsAlive",
        "VideoCall:GetIncidentCallTranscripts",
    ] {
        executors.register_job(job_name, Arc::clone(&video_call_executor));
    }

    // 4. ACME SSL primary host & custom domain ordering/renewal (#14444)
    let acme_executor: Arc<dyn DomainJobExecutor> = Arc::new(AcmeSslJobExecutor { pool, env });
    for job_name in [
        "CoreSSL:EnsurePrimaryHostCertificate",
        "StatusPageCerts:OrderSSL",
        "StatusPageCerts:RenewCerts",
        "DashboardCerts:OrderSSL",
        "DashboardCerts:RenewCerts",
        "FormCerts:OrderSSL",
        "FormCerts:RenewCerts",
    ] {
        executors.register_job(job_name, Arc::clone(&acme_executor));
    }
}

#[derive(Debug, Clone)]
struct NetworkParityJobExecutor {
    pool: PgPool,
}

#[async_trait]
impl DomainJobExecutor for NetworkParityJobExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        if ctx.deadline.has_passed() {
            return Ok(JobExecutionResult {
                records_processed: 0,
                summary: format!("{} skipped: deadline exceeded", spec.name),
            });
        }
        let records_processed = match spec.name {
            "NetworkAlertPolicy:ReconcilePolicies" => reconcile_network_alert_policies(&self.pool)
                .await
                .map_err(|err| HandlerError::Failed(err.to_string()))?,
            "NetworkSite:RecomputeDueRollups" => recompute_due_network_site_rollups(&self.pool)
                .await
                .map_err(|err| HandlerError::Failed(err.to_string()))?,
            "NetworkDeviceDiscovery:RequeueRecurringScans" => {
                requeue_recurring_discovery_scans(&self.pool)
                    .await
                    .map_err(|err| HandlerError::Failed(err.to_string()))?
            }
            "NetworkDeviceDiscovery:RunDiscoveryImports" => {
                process_queued_discovery_imports(&self.pool)
                    .await
                    .map_err(|err| HandlerError::Failed(err.to_string()))?
            }
            "NetworkDeviceDiscovery:ProcessAutoImportRules" => {
                process_auto_import_rules(&self.pool)
                    .await
                    .map_err(|err| HandlerError::Failed(err.to_string()))?
            }
            other => {
                return Err(HandlerError::Failed(format!(
                    "Unexpected network parity job '{other}'"
                )));
            }
        };
        Ok(JobExecutionResult {
            records_processed,
            summary: format!("{} processed {records_processed} items", spec.name),
        })
    }
}

struct WorkspaceMessagingJobExecutor {
    pool: PgPool,
    service: Arc<PgService>,
    slack: SlackClient,
    teams: MicrosoftTeamsClient,
}

impl std::fmt::Debug for WorkspaceMessagingJobExecutor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkspaceMessagingJobExecutor")
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl DomainJobExecutor for WorkspaceMessagingJobExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        if ctx.deadline.has_passed() {
            return Ok(JobExecutionResult {
                records_processed: 0,
                summary: format!("{} skipped: deadline exceeded", spec.name),
            });
        }
        let now = Utc::now();
        let records_processed = match spec.name {
            "WorkspaceNotificationSummary:SendSummary" => {
                let ids: Vec<Uuid> = sqlx::query_scalar(
                    r#"SELECT "_id"
                       FROM "WorkspaceNotificationSummary"
                       WHERE "deletedAt" IS NULL
                         AND "isEnabled" = TRUE
                         AND "nextSendAt" IS NOT NULL
                         AND "nextSendAt" <= $1
                       ORDER BY "nextSendAt" ASC
                       LIMIT 100"#,
                )
                .bind(now)
                .fetch_all(&self.pool)
                .await
                .map_err(|err| HandlerError::Failed(err.to_string()))?;
                let mut sent = 0u64;
                for summary_id in ids {
                    if ctx.deadline.has_passed() {
                        break;
                    }
                    match send_workspace_notification_summary(
                        &self.pool,
                        &self.service,
                        &self.slack,
                        &self.teams,
                        &summary_id.to_string(),
                    )
                    .await
                    {
                        Ok(count) => sent += count as u64,
                        Err(err) => {
                            tracing::warn!(
                                %summary_id,
                                error = %err,
                                "WorkspaceNotificationSummary:SendSummary failed for summary"
                            );
                        }
                    }
                }
                sent
            }
            "WorkspaceUserGroup:SyncUserGroups" => {
                let group_ids: Vec<Uuid> = sqlx::query_scalar(
                    r#"SELECT "_id"
                       FROM "WorkspaceUserGroup"
                       WHERE "deletedAt" IS NULL
                         AND ("nextSyncAt" IS NULL OR "nextSyncAt" <= $1)
                       ORDER BY "nextSyncAt" ASC NULLS FIRST
                       LIMIT 100"#,
                )
                .bind(now)
                .fetch_all(&self.pool)
                .await
                .map_err(|err| HandlerError::Failed(err.to_string()))?;
                let mut synced = 0u64;
                for group_id in group_ids {
                    if ctx.deadline.has_passed() {
                        break;
                    }
                    let on_call_users: Vec<Uuid> = sqlx::query_scalar(
                        r#"SELECT DISTINCT s."currentUserIdOnRoster"
                           FROM "WorkspaceUserGroupOnCallDutyPolicySchedule" AS j
                           JOIN "OnCallDutyPolicySchedule" AS s
                             ON s."_id" = j."onCallDutyPolicyScheduleId"
                           WHERE j."workspaceUserGroupId" = $1
                             AND s."deletedAt" IS NULL
                             AND s."currentUserIdOnRoster" IS NOT NULL"#,
                    )
                    .bind(group_id)
                    .fetch_all(&self.pool)
                    .await
                    .map_err(|err| HandlerError::Failed(err.to_string()))?;
                    let user_ids: Vec<String> =
                        on_call_users.into_iter().map(|id| id.to_string()).collect();
                    match sync_workspace_user_group(
                        &self.pool,
                        &self.service,
                        &self.slack,
                        &group_id.to_string(),
                        &user_ids,
                    )
                    .await
                    {
                        Ok(_) => synced += 1,
                        Err(err) => {
                            tracing::warn!(
                                %group_id,
                                error = %err,
                                "WorkspaceUserGroup:SyncUserGroups failed for group"
                            );
                        }
                    }
                }
                synced
            }
            "MicrosoftTeams:SyncReactionNotes" => {
                sync_microsoft_teams_reaction_notes(&self.pool, &self.service, &self.teams).await
                    as u64
            }
            other => {
                return Err(HandlerError::Failed(format!(
                    "Unexpected workspace messaging job '{other}'"
                )));
            }
        };
        Ok(JobExecutionResult {
            records_processed,
            summary: format!("{} processed {records_processed} items", spec.name),
        })
    }
}

#[derive(Debug, Clone)]
struct VideoCallJobExecutor {
    pool: PgPool,
    env: EnvSource,
}

impl VideoCallJobExecutor {
    fn token_store(&self) -> VideoCallOAuthTokenStore {
        let oauth = LiveVideoCallOAuthProvider::from_env(&self.env);
        VideoCallOAuthTokenStore::new(
            oauth,
            crate::keys::encryption_secret(&self.env),
            self.env.previous_encryption_secret(),
        )
    }

    async fn poll_incident_call_transcripts(
        &self,
        ctx: &WorkerJobContext,
    ) -> Result<u64, HandlerError> {
        let now = Utc::now();
        let next_attempt = now + ChronoDuration::minutes(15);
        let rows = sqlx::query(
            r#"SELECT "_id", "projectId", "incidentId", "provider", "title",
                      "videoCallConnectionId", "externalMeetingId"
               FROM "IncidentVideoCall"
               WHERE "deletedAt" IS NULL
                 AND "transcriptFetchStatus" = 'Waiting'
                 AND "transcriptSignInRemovedAt" IS NULL
                 AND ("transcriptFetchNextAttemptAt" IS NULL OR "transcriptFetchNextAttemptAt" <= $1)
               ORDER BY "transcriptFetchNextAttemptAt" ASC NULLS FIRST, "createdAt" ASC
               LIMIT 25"#,
        )
        .bind(now)
        .fetch_all(&self.pool)
        .await
        .map_err(|err| HandlerError::Failed(err.to_string()))?;

        if rows.is_empty() {
            return Ok(0);
        }

        let token_store = self.token_store();
        let endpoints = VideoCallProviderEndpoints::from_env();
        let transcript_provider = PgTranscriptProvider::new(
            self.pool.clone(),
            crate::keys::encryption_secret(&self.env),
            self.env.previous_encryption_secret(),
        );

        let mut fetched = 0u64;
        for row in rows {
            if ctx.deadline.has_passed() {
                break;
            }
            let call_id: Uuid = row
                .try_get("_id")
                .map_err(|err| HandlerError::Failed(err.to_string()))?;
            let project_id: Uuid = row
                .try_get("projectId")
                .map_err(|err| HandlerError::Failed(err.to_string()))?;
            let incident_id: Option<Uuid> = row.try_get("incidentId").ok().flatten();
            let provider: String = row.try_get("provider").unwrap_or_default();
            let title: String = row.try_get("title").unwrap_or_default();
            let connection_id: Option<Uuid> = row.try_get("videoCallConnectionId").ok().flatten();
            let external_meeting_id: Option<String> = row
                .try_get::<Option<String>, _>("externalMeetingId")
                .ok()
                .flatten()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());

            let normalized_provider = provider
                .trim()
                .to_ascii_lowercase()
                .replace([' ', '-', '_'], "");

            // Refresh OAuth access token when a connection is linked so provider
            // API calls (Google Meet, Zoom, Microsoft Teams) always use a fresh token.
            let resolved_token = if let Some(conn_id) = connection_id {
                match token_store.get_access_token(&self.pool, conn_id, now).await {
                    Ok(token) => Some(token),
                    Err(err) => {
                        tracing::warn!(
                            %call_id,
                            %conn_id,
                            error = %err,
                            "VideoCall:GetIncidentCallTranscripts token refresh failed"
                        );
                        None
                    }
                }
            } else {
                None
            };
            let connected_account_id = resolved_token
                .as_ref()
                .and_then(|token| token.connected_account_id.clone());

            let fetched_outcome: Result<Option<String>, String> =
                if matches!(normalized_provider.as_str(), "googlemeet" | "meet") {
                    match (resolved_token.as_ref(), external_meeting_id.as_deref()) {
                        (Some(token), Some(space_or_conference)) => {
                            fetch_google_meet_transcript_text(
                                &endpoints,
                                &token.access_token,
                                space_or_conference,
                            )
                            .await
                        }
                        _ => Ok(None),
                    }
                } else {
                    let record = IncidentVideoCallRecord {
                        id: call_id.to_string(),
                        project_id: project_id.to_string(),
                        incident_id: incident_id.map(|id| id.to_string()).unwrap_or_default(),
                        provider: provider.clone(),
                        title,
                        transcript: None,
                        transcript_source: None,
                        call_summary_status: CallSummaryStatus::NotStarted,
                        call_summary: None,
                        call_summary_text: None,
                        suggested_root_cause: None,
                        root_cause_suggestion_status: None,
                        root_cause_suggestion_reviewed_at: None,
                        root_cause_suggestion_reviewed_by_user_id: None,
                        posted_channel_names: Vec::new(),
                        undeletable_channel_names: Vec::new(),
                    };
                    match transcript_provider
                        .fetch_from_provider(&project_id.to_string(), &record)
                        .await
                    {
                        Ok(ProviderTranscriptResult::Found { text, .. }) => Ok(Some(text)),
                        Ok(ProviderTranscriptResult::Unavailable { reason, .. }) => Err(reason),
                        Err(err) => Err(err.to_string()),
                    }
                };

            match fetched_outcome {
                Ok(Some(text)) if !text.trim().is_empty() => {
                    sqlx::query(
                        r#"UPDATE "IncidentVideoCall"
                           SET "transcript" = $2,
                               "transcriptSource" = 'Provider',
                               "transcriptAddedAt" = $3,
                               "transcriptFetchStatus" = NULL,
                               "transcriptFetchReason" = NULL,
                               "transcriptFetchCheckedAt" = $3,
                               "transcriptFetchNextAttemptAt" = NULL,
                               "transcriptSignInAccountId" = COALESCE("transcriptSignInAccountId", $4),
                               "updatedAt" = $3,
                               "version" = "version" + 1
                           WHERE "_id" = $1"#,
                    )
                    .bind(call_id)
                    .bind(&text)
                    .bind(now)
                    .bind(connected_account_id.as_deref())
                    .execute(&self.pool)
                    .await
                    .map_err(|err| HandlerError::Failed(err.to_string()))?;
                    fetched += 1;
                }
                Ok(_) => {
                    sqlx::query(
                        r#"UPDATE "IncidentVideoCall"
                           SET "transcriptFetchCheckedAt" = $2,
                               "transcriptFetchNextAttemptAt" = $3,
                               "transcriptFetchReason" = 'NotReady',
                               "updatedAt" = $2
                           WHERE "_id" = $1"#,
                    )
                    .bind(call_id)
                    .bind(now)
                    .bind(next_attempt)
                    .execute(&self.pool)
                    .await
                    .map_err(|err| HandlerError::Failed(err.to_string()))?;
                }
                Err(reason) => {
                    sqlx::query(
                        r#"UPDATE "IncidentVideoCall"
                           SET "transcriptFetchCheckedAt" = $2,
                               "transcriptFetchNextAttemptAt" = $3,
                               "transcriptFetchReason" = $4,
                               "updatedAt" = $2
                           WHERE "_id" = $1"#,
                    )
                    .bind(call_id)
                    .bind(now)
                    .bind(next_attempt)
                    .bind(reason)
                    .execute(&self.pool)
                    .await
                    .map_err(|err| HandlerError::Failed(err.to_string()))?;
                }
            }
        }
        Ok(fetched)
    }
}

#[async_trait]
impl DomainJobExecutor for VideoCallJobExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        if ctx.deadline.has_passed() {
            return Ok(JobExecutionResult {
                records_processed: 0,
                summary: format!("{} skipped: deadline exceeded", spec.name),
            });
        }
        let records_processed = match spec.name {
            "VideoCall:KeepVideoCallSignInsAlive" => {
                const KEEP_ALIVE_IDLE_DAYS: i64 = 7;
                self.token_store()
                    .keep_sign_ins_alive(&self.pool, KEEP_ALIVE_IDLE_DAYS, Utc::now())
                    .await
                    .map_err(HandlerError::Failed)?
            }
            "VideoCall:GetIncidentCallTranscripts" => {
                self.poll_incident_call_transcripts(ctx).await?
            }
            other => {
                return Err(HandlerError::Failed(format!(
                    "Unexpected video call job '{other}'"
                )));
            }
        };
        Ok(JobExecutionResult {
            records_processed,
            summary: format!("{} processed {records_processed} items", spec.name),
        })
    }
}

#[derive(Debug, Clone)]
struct AcmeSslJobExecutor {
    pool: PgPool,
    env: EnvSource,
}

impl AcmeSslJobExecutor {
    async fn ensure_primary_host_certificate(&self) -> Result<u64, HandlerError> {
        let provision_ssl = self
            .env
            .parse_bool("PROVISION_SSL", false, false, &mut Vec::new());
        if !provision_ssl || self.env.get_non_empty("SSL_CERTIFICATE_FILE").is_some() {
            return Ok(0);
        }
        let Some(host) = self
            .env
            .get_non_empty("HOST")
            .map(|h| h.trim().to_ascii_lowercase())
            .filter(|h| !h.is_empty() && h != "localhost" && h != "127.0.0.1")
        else {
            return Ok(0);
        };
        let executor =
            core_domain::build_acme_executor(&self.env, true).map_err(HandlerError::Failed)?;
        let storage = core_domain::acme_storage(self.pool.clone(), &self.env);
        let options = AcmeOrderOptions {
            is_primary_host: true,
            ..AcmeOrderOptions::default()
        };
        let outcome = executor
            .ensure_certificate_for_domain(
                &host,
                &storage,
                ChronoDuration::days(DEFAULT_RENEWAL_LEAD_DAYS),
                false,
                Utc::now(),
                &options,
            )
            .await
            .map_err(|err| HandlerError::Failed(err.real_reason()))?;
        Ok(match outcome {
            EnsureCertificateOutcome::StillValid(_) => 0,
            EnsureCertificateOutcome::Issued(_) | EnsureCertificateOutcome::Renewed(_) => 1,
        })
    }

    async fn process_custom_domain_certs(
        &self,
        table_name: &'static str,
        renew_only: bool,
        ctx: &WorkerJobContext,
    ) -> Result<u64, HandlerError> {
        let select_sql = if renew_only {
            format!(
                r#"SELECT "_id", "fullDomain", FALSE AS force_reissue
                   FROM "{table_name}"
                   WHERE "deletedAt" IS NULL
                     AND "isCnameVerified" = TRUE
                     AND COALESCE("isCustomCertificate", FALSE) = FALSE
                     AND "isSslProvisioned" = TRUE
                   ORDER BY "updatedAt" ASC
                   LIMIT 50"#
            )
        } else {
            format!(
                r#"SELECT "_id", "fullDomain", ("certificateReissueRequestedAt" IS NOT NULL) AS force_reissue
                   FROM "{table_name}"
                   WHERE "deletedAt" IS NULL
                     AND "isCnameVerified" = TRUE
                     AND COALESCE("isCustomCertificate", FALSE) = FALSE
                     AND (COALESCE("isSslProvisioned", FALSE) = FALSE OR "certificateReissueRequestedAt" IS NOT NULL)
                   ORDER BY "updatedAt" ASC
                   LIMIT 25"#
            )
        };
        let rows = sqlx::query(sqlx::AssertSqlSafe(select_sql))
            .fetch_all(&self.pool)
            .await
            .map_err(|err| HandlerError::Failed(err.to_string()))?;
        if rows.is_empty() {
            return Ok(0);
        }

        let executor =
            core_domain::build_acme_executor(&self.env, false).map_err(HandlerError::Failed)?;
        let storage = core_domain::acme_storage(self.pool.clone(), &self.env);
        let update_ok_sql = format!(
            r#"UPDATE "{table_name}"
               SET "isSslOrdered" = TRUE,
                   "isSslProvisioned" = TRUE,
                   "certificateReissueRequestedAt" = NULL,
                   "certificateNotice" = NULL,
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1"#
        );
        let update_notice_sql = format!(
            r#"UPDATE "{table_name}"
               SET "certificateNotice" = $2,
                   "updatedAt" = NOW()
               WHERE "_id" = $1"#
        );

        let mut processed = 0u64;
        for row in rows {
            if ctx.deadline.has_passed() {
                break;
            }
            let domain_id: Uuid = row
                .try_get("_id")
                .map_err(|err| HandlerError::Failed(err.to_string()))?;
            let full_domain: String = row
                .try_get::<Option<String>, _>("fullDomain")
                .ok()
                .flatten()
                .unwrap_or_default();
            if full_domain.trim().is_empty() {
                continue;
            }
            let force_reissue: bool = row.try_get("force_reissue").unwrap_or(false);
            match executor
                .ensure_certificate_for_domain(
                    &full_domain,
                    &storage,
                    ChronoDuration::days(DEFAULT_RENEWAL_LEAD_DAYS),
                    force_reissue,
                    Utc::now(),
                    &AcmeOrderOptions::default(),
                )
                .await
            {
                Ok(outcome) => {
                    if !renew_only
                        || matches!(
                            outcome,
                            EnsureCertificateOutcome::Issued(_)
                                | EnsureCertificateOutcome::Renewed(_)
                        )
                    {
                        sqlx::query(sqlx::AssertSqlSafe(update_ok_sql.as_str()))
                            .bind(domain_id)
                            .execute(&self.pool)
                            .await
                            .map_err(|err| HandlerError::Failed(err.to_string()))?;
                        processed += 1;
                    }
                }
                Err(err) => {
                    let notice = err.real_reason();
                    tracing::warn!(
                        table = table_name,
                        %domain_id,
                        domain = %full_domain,
                        error = %notice,
                        "ACME custom domain certificate job failed"
                    );
                    let _ = sqlx::query(sqlx::AssertSqlSafe(update_notice_sql.as_str()))
                        .bind(domain_id)
                        .bind(notice)
                        .execute(&self.pool)
                        .await;
                }
            }
        }
        Ok(processed)
    }
}

#[async_trait]
impl DomainJobExecutor for AcmeSslJobExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        if ctx.deadline.has_passed() {
            return Ok(JobExecutionResult {
                records_processed: 0,
                summary: format!("{} skipped: deadline exceeded", spec.name),
            });
        }
        let records_processed = match spec.name {
            "CoreSSL:EnsurePrimaryHostCertificate" => {
                self.ensure_primary_host_certificate().await?
            }
            "StatusPageCerts:OrderSSL" => {
                self.process_custom_domain_certs("StatusPageDomain", false, ctx)
                    .await?
            }
            "StatusPageCerts:RenewCerts" => {
                self.process_custom_domain_certs("StatusPageDomain", true, ctx)
                    .await?
            }
            "DashboardCerts:OrderSSL" => {
                self.process_custom_domain_certs("DashboardDomain", false, ctx)
                    .await?
            }
            "DashboardCerts:RenewCerts" => {
                self.process_custom_domain_certs("DashboardDomain", true, ctx)
                    .await?
            }
            "FormCerts:OrderSSL" => {
                self.process_custom_domain_certs("FormDomain", false, ctx)
                    .await?
            }
            "FormCerts:RenewCerts" => {
                self.process_custom_domain_certs("FormDomain", true, ctx)
                    .await?
            }
            other => {
                return Err(HandlerError::Failed(format!(
                    "Unexpected ACME SSL job '{other}'"
                )));
            }
        };
        Ok(JobExecutionResult {
            records_processed,
            summary: format!("{} processed {records_processed} certificates", spec.name),
        })
    }
}
