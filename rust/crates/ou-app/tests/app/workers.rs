//! The background jobs: started on Node's queues and schedules, stopped as
//! the server begins to shut down, and not started on a database that does
//! not answer; and the queue size KEDA scales them on.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ou_app::datastores::Datastores;
use ou_app::edition::decide;
use ou_app::enterprise::{EnterpriseBranding, EnterpriseModule};
use ou_app::workers::{self, ServerProductsGate};
use ou_cache::CacheBackend;
use ou_config::EnvSource;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_frontend_host::spa::ProductBranding;
use ou_jobs::EnqueueJob;
use ou_runtime::StartupGate;
use ou_workers::owner_dispatch::OwnerProductGate;
use ou_workers::queues::QueueName;
use ou_workers::run_history::RECORDS_SINCE_KEY;
use ou_workers::{
    BrandingSource, DriverSettings, PgQueueBackend, WorkerConfig, WorkerError, WorkerQueueBackend,
    WorkerRuntime, TELEMETRY_INSERT_BACKPRESSURE_KEY,
};
use serde_json::json;

use crate::support::{
    compose, composition, get, image, logged, mounted, Services, TestResult, LIMIT,
};

#[tokio::test]
async fn the_background_jobs_work_node_s_queues_until_the_server_shuts_down() -> TestResult {
    logged();
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    // A setting that is no switch is said in the log, and read as Node
    // reads it: on.
    let composition =
        composition(&services, &[("CACHE_GENERATIONS_PUBSUB_ENABLED", "maybe")]).await?;
    let valkey = composition
        .datastores
        .cache
        .clone()
        .ok_or("the test's Valkey")?;
    workers::ensure_queue(&composition.datastores.postgres).await?;
    // Made already: nothing to do.
    workers::ensure_queue(&composition.datastores.postgres).await?;
    let jobs = workers::start(&composition).await?;
    let info = jobs.runtime.runtime_info();
    assert!(
        info["queuesWorked"]
            .as_array()
            .is_some_and(|queues| !queues.is_empty()),
        "{info}"
    );
    assert_eq!(
        jobs.runtime.unported_jobs(),
        &[],
        "expected zero unported core jobs in Community Edition: {info}"
    );
    assert_eq!(info["unportedJobs"], json!([]), "{info}");
    // The on-call policy runs' jobs, the packet capture sweeps, every kind's connection test
    // expiry, the discovered devices' age-out, the telemetry retention sweeps and the monitor
    // heartbeat sweep run here.
    let check_heartbeat = ou_monitor::incoming_jobs::CHECK_HEARTBEAT;
    let mut ported = vec![
        ou_domain_incidents::policy_runs::stuck::TIMEOUT_STUCK_EXECUTIONS,
        ou_domain_core::infra_jobs::packet_capture::FAIL_STALE_CAPTURES,
        ou_domain_core::infra_jobs::packet_capture::DELETE_EXPIRED_CAPTURES,
        ou_domain_core::infra_jobs::discovered_device_age_out::AGE_OUT_DISCOVERED_DEVICES,
        ou_telemetry_jobs::telemetry_usage::jobs::DELETE_OLD_TELEMETRY_USAGE,
        check_heartbeat,
        "TelemetryMonitor:MonitorTelemetryMonitor",
    ];
    ported.extend(
        ou_domain_core::infra_jobs::connection_tests::KINDS
            .iter()
            .map(|kind| kind.job_name),
    );
    for ported in ported {
        assert!(
            !jobs
                .runtime
                .unported_jobs()
                .iter()
                .any(|job| job.job_name == ported),
            "{ported}: {info}"
        );
    }
    // MonitorIngest, TelemetryMonitorEvaluation, Workflow, Runbook, and all 6
    // background consumer queues are worked via also_work and registered.
    for queue_name in [
        "MonitorIngest",
        "TelemetryMonitorEvaluation",
        "Workflow",
        "Runbook",
        "MarketingEvent",
        "AuditLogWrite",
        "RecordCreatedFollowUp",
        "AIInvestigation",
        "Telemetry",
        "SessionReplay",
    ] {
        assert!(
            info["queuesWorked"]
                .as_array()
                .is_some_and(|queues| queues.iter().any(|q| q == queue_name)),
            "expected {queue_name} in queuesWorked: {info}"
        );
    }
    for handler_name in [
        ou_monitor::ingest_jobs::jobs::PROBE_INGEST,
        ou_monitor::ingest_jobs::jobs::INCOMING_REQUEST_INGEST,
        ou_monitor::telemetry_monitor::extra_ingest_jobs::SERVER_MONITOR_INGEST,
        ou_monitor::telemetry_monitor::extra_ingest_jobs::INCOMING_EMAIL_INGEST,
        ou_monitor::telemetry_monitor::TELEMETRY_MONITOR_EVALUATION_JOB,
        ou_monitor::telemetry_monitor::EVALUATE_TELEMETRY_MONITOR_JOB,
        ou_workflow::WORKFLOW_RUN_JOB_NAME,
        ou_runbook::RUNBOOK_EXECUTION_JOB_NAME,
    ] {
        assert!(
            jobs.runtime.dictionary().has(handler_name),
            "{handler_name} handler must be registered"
        );
    }
    // ServerAlerts:Standby BasicCron timer is scheduled outside the queue subsystem.
    assert!(
        jobs.runtime
            .basic_cron()
            .job_names()
            .iter()
            .any(|name| name == ou_workers::cron::SERVER_ALERTS_STANDBY_JOB_NAME),
        "ServerAlerts:Standby must be scheduled: {:?}",
        jobs.runtime.basic_cron().job_names()
    );
    assert!(!jobs.driver.is_finished());

    // Enqueue a scheduled run of `IncomingRequestMonitor:CheckHeartbeat` and
    // confirm the driver executes it and `ValkeyRunRecorder` writes run history.
    let queue = PgQueueBackend::new(composition.datastores.postgres.clone());
    queue
        .enqueue(&EnqueueJob::new(
            QueueName::WorkerCritical.as_str(),
            json!({
                "jobName": check_heartbeat,
                "isScheduledRun": true,
                "data": {},
            }),
        ))
        .await?;
    let deadline = tokio::time::Instant::now() + LIMIT;
    loop {
        let backlog = queue.backlog_size(QueueName::WorkerCritical).await?;
        let since = valkey.get(RECORDS_SINCE_KEY).await?;
        if backlog == 0 && since.is_some() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {check_heartbeat} to run and record in Valkey (backlog={backlog}, since={since:?})"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    composition.gate.begin_shutdown();
    let report = tokio::time::timeout(LIMIT, jobs.driver).await???;
    assert!(!report.queues.is_empty(), "{report:?}");
    assert!(report.jobs_taken >= 1, "{report:?}");
    Ok(())
}

#[tokio::test]
async fn the_background_jobs_do_not_start_on_a_database_that_does_not_answer() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    // Without the caches' announcements, as a setting can turn them off.
    let off = [("CACHE_GENERATIONS_PUBSUB_ENABLED", "false")];
    let composition = composition(&services, &off).await?;
    workers::ensure_queue(&composition.datastores.postgres).await?;
    composition.datastores.postgres.close().await;
    let Err(unmade) = workers::ensure_queue(&composition.datastores.postgres).await else {
        return Err("the job queue's tables were made on a closed pool".into());
    };
    assert!(
        unmade.starts_with("the job queue's tables cannot be made: "),
        "{unmade}"
    );
    match workers::start(&composition).await {
        Ok(jobs) => Err(format!("started: {jobs:?}").into()),
        Err(error) => {
            assert!(
                error.starts_with("the background jobs cannot start: "),
                "{error}"
            );
            Ok(())
        }
    }
}

#[tokio::test]
async fn a_driver_whose_runtime_did_not_boot_stops_at_once_and_says_why() -> TestResult {
    logged();
    let env = EnvSource::from_pairs(Vec::<(String, String)>::new());
    let runtime = Arc::new(WorkerRuntime::in_memory(WorkerConfig::from_env(&env)));
    let driver = workers::drive(runtime, DriverSettings::default(), std::future::pending());
    let outcome = tokio::time::timeout(LIMIT, driver).await??;
    assert!(
        matches!(outcome, Err(WorkerError::BootGateClosed)),
        "{outcome:?}"
    );
    Ok(())
}

#[tokio::test]
async fn the_jobs_see_the_server_begin_to_shut_down() -> TestResult {
    let gate = StartupGate::new("OneUptime", "the routes");
    gate.open();
    let watching = tokio::spawn(workers::shutting_down(gate.clone()));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!watching.is_finished());
    gate.begin_shutdown();
    tokio::time::timeout(LIMIT, watching).await??;
    Ok(())
}

/// Where the background jobs do not run, the root queue size is still theirs:
/// it leaves out the queues that insert into ClickHouse while ClickHouse
/// pushes back, which Node's key in Valkey says, so KEDA adds no workers to
/// store telemetry a refusing ClickHouse would not take.
#[tokio::test]
async fn the_queue_size_leaves_out_the_clickhouse_inserts_while_clickhouse_pushes_back(
) -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let env = services.env(&[("APP_ROLE", "ingest"), ("WORKER_QUEUES", "Telemetry")]);
    let files = image()?;
    let server = compose(&env, files.path(), Vec::new()).await?;
    let datastores = Datastores::connect(&env, LIMIT).await?;
    let Some(valkey) = datastores.cache.clone() else {
        return Err("the test Valkey did not answer".into());
    };
    // The boot mounts the routes once Node's job queue table is there.
    mounted(&server).await?;
    let empty = get(&server.router, "/metrics/queue-size", &[]).await?;
    assert_eq!(empty.json()?, json!({"queueSize": 0}));
    PgQueueBackend::new(datastores.postgres.clone())
        .enqueue(&EnqueueJob::new("Telemetry", json!({"batch": 1})))
        .await?;
    let size = get(&server.router, "/metrics/queue-size", &[]).await?;
    assert_eq!(size.json()?, json!({"queueSize": 1}));

    // A writer whose insert ClickHouse refused marks it for two minutes.
    valkey
        .set(
            TELEMETRY_INSERT_BACKPRESSURE_KEY,
            "1765584000000".to_string(),
            Duration::from_secs(30),
        )
        .await?;
    let pushing_back = get(&server.router, "/metrics/queue-size", &[]).await;
    valkey.delete(TELEMETRY_INSERT_BACKPRESSURE_KEY).await?;
    assert_eq!(pushing_back?.json()?, json!({"queueSize": 0}));
    let size = get(&server.router, "/metrics/queue-size", &[]).await?;
    assert_eq!(size.json()?, json!({"queueSize": 1}));
    Ok(())
}

/// An Enterprise module whose branding names the product, or names nothing.
#[derive(Debug)]
struct Branded(Option<&'static str>);

#[async_trait]
impl EnterpriseModule for Branded {
    fn name(&self) -> &str {
        "branded"
    }

    fn version(&self) -> &str {
        "0.0.1"
    }

    async fn product_branding(&self) -> Option<ProductBranding> {
        Some(ProductBranding {
            product_name: self.0.map(str::to_string),
            ..ProductBranding::default()
        })
    }
}

#[tokio::test]
async fn the_jobs_get_the_servers_stores_name_environment_and_billing() -> TestResult {
    logged();
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let billing = [
        ("BILLING_ENABLED", "true"),
        ("ALLOW_BILLING_WITHOUT_ENTERPRISE", "true"),
    ];
    let mut composition = composition(&services, &billing).await?;
    let valkey = composition
        .datastores
        .cache
        .clone()
        .ok_or("the test's Valkey")?;

    let deps = workers::executor_deps(&composition, false);
    assert!(deps.clickhouse.is_some());
    assert!(deps
        .valkey
        .as_ref()
        .is_some_and(|v| Arc::ptr_eq(v, &valkey)));
    assert!(deps.pubsub.is_none());
    assert!(deps.billing_enabled);
    assert_eq!(deps.env.get("BILLING_ENABLED"), Some("true"));
    // The Community Edition: OneUptime's own name.
    assert_eq!(deps.branding.product_name().await, None);
    let announcing = workers::executor_deps(&composition, true);
    assert!(announcing.pubsub.is_some());

    // An Enterprise server's jobs write the name its module gives.
    let module: Arc<dyn EnterpriseModule> = Arc::new(Branded(Some("Acme Status")));
    composition.edition = decide(&composition.env, Some(module))?;
    let deps = workers::executor_deps(&composition, false);
    assert_eq!(
        deps.branding.product_name().await.as_deref(),
        Some("Acme Status")
    );
    Ok(())
}

#[tokio::test]
async fn workers_start_with_all_351_core_jobs_and_6_queue_consumers_without_valkey() -> TestResult {
    logged();
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let mut comp = composition(&services, &[]).await?;
    // Simulate single-node zero-Valkey mode.
    comp.datastores.cache = None;
    workers::ensure_queue(&comp.datastores.postgres).await?;
    let jobs = workers::start(&comp).await?;
    let info = jobs.runtime.runtime_info();
    assert!(
        jobs.runtime.unported_jobs().is_empty(),
        "expected 0 unported core jobs in single-node mode: {info}"
    );
    for queue_name in [
        "MarketingEvent",
        "AuditLogWrite",
        "RecordCreatedFollowUp",
        "AIInvestigation",
        "Telemetry",
        "SessionReplay",
        "MonitorIngest",
        "TelemetryMonitorEvaluation",
        "Workflow",
        "Runbook",
    ] {
        assert!(
            info["queuesWorked"]
                .as_array()
                .is_some_and(|queues| queues.iter().any(|q| q == queue_name)),
            "expected {queue_name} in single-node queuesWorked: {info}"
        );
    }
    comp.gate.begin_shutdown();
    let _report = tokio::time::timeout(LIMIT, jobs.driver).await???;
    Ok(())
}

#[tokio::test]
async fn a_module_that_names_nothing_leaves_oneuptime_s_own_name() -> TestResult {
    let unnamed: Arc<dyn EnterpriseModule> = Arc::new(Branded(None));
    assert_eq!(EnterpriseBranding(unnamed).product_name().await, None);
    Ok(())
}

#[tokio::test]
async fn an_owner_job_is_held_back_while_every_product_of_its_table_is_switched_off() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    sqlx::query(
        "UPDATE \"GlobalConfig\" SET \"serverProducts\" = '{\"off\": [\"openstack\", \"data-observability\"]}' WHERE _id = '00000000-0000-0000-0000-000000000000'",
    )
    .execute(&pool)
    .await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let gate = ServerProductsGate(ServerProducts::new(service, "", false));
    assert_eq!(gate.is_table_off("OpenStackCloudOwnerUser").await, Ok(true));
    assert_eq!(gate.is_table_off("IoTFleetOwnerUser").await, Ok(false));
    // A data store's owners are told while Data Security is on.
    assert_eq!(gate.is_table_off("DataStoreOwnerUser").await, Ok(false));
    Ok(())
}
