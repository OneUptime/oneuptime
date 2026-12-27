//! The background jobs: started on Node's queues and schedules, stopped as
//! the server begins to shut down, and not started on a database that does
//! not answer; and the queue size KEDA scales them on.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use ou_admin::health_catalogue::catalogue;
use ou_admin::health_findings::MONITORED_QUEUES;
use ou_admin::scheduled_jobs::scheduled_job_findings;
use ou_app::datastores::{blob_store_is_explicitly_configured, Datastores};
use ou_app::edition::decide;
use ou_app::enterprise::{EnterpriseBranding, EnterpriseModule};
use ou_app::workers::{self, requeue_waiting_workflows_on_boot, ServerProductsGate};
use ou_cache::CacheBackend;
use ou_config::setup::InstallKind;
use ou_config::EnvSource;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_frontend_host::spa::ProductBranding;
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_runtime::StartupGate;
use ou_workers::catalog::find_job_spec;
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::owner_dispatch::OwnerProductGate;
use ou_workers::queues::QueueName;
use ou_workers::{
    BrandingSource, DriverSettings, PgQueueBackend, WorkerConfig, WorkerError, WorkerQueueBackend,
    WorkerRuntime, TELEMETRY_INSERT_BACKPRESSURE_KEY,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::io::copy_bidirectional;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{oneshot, watch};
use uuid::Uuid;

use crate::support::{
    compose, composition, get, image, logged, master_admin_cookie, mounted, on_a_stack_of_its_own,
    Services, TestResult, LIMIT,
};
use crate::without_valkey::{booted, health_that_finds, server};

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
    // No core job is unported but those the not-ported register says are not run, each
    // named with its issue.
    let unported: std::collections::BTreeSet<String> = jobs
        .runtime
        .unported_jobs()
        .iter()
        .map(|job| job.job_name.to_string())
        .collect();
    assert_eq!(unported, crate::not_ported::not_run_core_jobs(), "{info}");
    assert!(
        jobs.runtime
            .unported_jobs()
            .iter()
            .all(|job| job.issue.is_some() && job.missing.is_some()),
        "{info}"
    );
    // The on-call policy runs' jobs, the packet capture sweeps, every kind's connection test
    // expiry, the discovered devices' age-out, the telemetry retention sweeps, the monitor
    // heartbeat sweep, the answers to GitHub threads and the revocation of the tokens code
    // fixes pushed with run here.
    let check_heartbeat = ou_monitor::incoming_jobs::CHECK_HEARTBEAT;
    let mut ported = vec![
        ou_domain_incidents::policy_runs::stuck::TIMEOUT_STUCK_EXECUTIONS,
        ou_domain_core::infra_jobs::packet_capture::FAIL_STALE_CAPTURES,
        ou_domain_core::infra_jobs::packet_capture::DELETE_EXPIRED_CAPTURES,
        ou_domain_core::infra_jobs::discovered_device_age_out::AGE_OUT_DISCOVERED_DEVICES,
        ou_telemetry_jobs::telemetry_usage::jobs::DELETE_OLD_TELEMETRY_USAGE,
        check_heartbeat,
        "TelemetryMonitor:MonitorTelemetryMonitor",
        ou_ai::code_fix::github_run_outcome_sweep::JOB_NAME,
        ou_ai::code_fix::runner_token::REVOKE_MINTED_TOKENS_JOB_NAME,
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
    // So do the custom domains' fifteen certificate jobs (#14509).
    for ported in ou_domain_core::custom_domain_certificates::jobs::job_names() {
        assert!(
            !jobs
                .runtime
                .unported_jobs()
                .iter()
                .any(|job| job.job_name == ported),
            "{ported}: {info}"
        );
    }
    // MonitorIngest, TelemetryMonitorEvaluation, Workflow, Runbook, and all 5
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
        "monitor-waiting-message",
        "monitor-waiting-record",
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
    // The ServerAlerts:Standby BasicCron timer, outside the queue subsystem, is
    // scheduled exactly when the not-ported register lets it run.
    assert_eq!(
        jobs.runtime
            .basic_cron()
            .job_names()
            .iter()
            .any(|name| name == ou_workers::cron::SERVER_ALERTS_STANDBY_JOB_NAME),
        !ou_workers::not_ported::is_not_run(ou_workers::cron::SERVER_ALERTS_STANDBY_JOB_NAME),
        "{:?}",
        jobs.runtime.basic_cron().job_names()
    );
    assert!(!jobs.driver.is_finished());

    // A scheduled run that is queued is run, and recorded.
    run_check_heartbeat(&composition.datastores.postgres).await?;

    composition.gate.begin_shutdown();
    let report = tokio::time::timeout(LIMIT, jobs.driver).await???;
    assert!(!report.queues.is_empty(), "{report:?}");
    assert!(report.jobs_taken >= 1, "{report:?}");
    Ok(())
}

/// Queues a scheduled run of the check of heartbeats, and waits until one that began since then
/// is recorded.
async fn run_check_heartbeat(pool: &PgPool) -> TestResult {
    let asked_at = Utc::now();
    PgQueueBackend::new(pool.clone())
        .enqueue(&EnqueueJob::new(
            QueueName::WorkerCritical.as_str(),
            json!({
                "jobName": ou_monitor::incoming_jobs::CHECK_HEARTBEAT,
                "isScheduledRun": true,
                "data": {},
            }),
        ))
        .await?;
    let recorded = async {
        loop {
            let runs: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*) FROM "ou_scheduled_job_runs"
                   WHERE "job_name" = $1 AND "attempted_at" >= $2"#,
            )
            .bind(ou_monitor::incoming_jobs::CHECK_HEARTBEAT)
            .bind(asked_at)
            .fetch_one(pool)
            .await?;
            if runs > 0 {
                return Ok::<(), sqlx::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(LIMIT, recorded)
        .await
        .map_err(|_| "no run of the check of heartbeats was recorded")??;
    Ok(())
}

/// The port of a way to the test's Valkey, and whether it is open: closed, Valkey has stopped.
pub async fn way_to_valkey(services: &Services) -> TestResult<(String, watch::Sender<bool>)> {
    let setting = |name: &str| {
        let pair = services.pairs.iter().find(|(known, _)| known == name);
        pair.map(|(_, value)| value.clone()).ok_or("no Valkey")
    };
    let valkey = format!("{}:{}", setting("VALKEY_HOST")?, setting("VALKEY_PORT")?);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port().to_string();
    let (set, is_open) = watch::channel(true);
    tokio::spawn(async move {
        while let Ok((mut near, _)) = listener.accept().await {
            let (valkey, mut is_open) = (valkey.clone(), is_open.clone());
            tokio::spawn(async move {
                if !*is_open.borrow_and_update() {
                    return;
                }
                let Ok(mut far) = TcpStream::connect(valkey).await else {
                    return;
                };
                tokio::select! {
                    _ = copy_bidirectional(&mut near, &mut far) => {}
                    _ = is_open.changed() => {}
                }
            });
        }
    });
    Ok((port, set))
}

/// The queue and the records of the runs are in PostgreSQL: once Valkey is back, OneUptime Health
/// says of no job that ran without it that it stopped (#17334).
#[tokio::test]
async fn a_job_that_ran_while_valkey_was_away_is_not_said_to_have_stopped() -> TestResult {
    logged();
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let (port, is_open) = way_to_valkey(&services).await?;
    let through = [("VALKEY_HOST", "127.0.0.1"), ("VALKEY_PORT", port.as_str())];
    let composition = composition(&services, &through).await?;
    let pool = composition.datastores.postgres.clone();
    workers::ensure_queue(&pool).await?;
    let jobs = workers::start(&composition).await?;
    run_check_heartbeat(&pool).await?;

    // Four of its intervals go by from then on, in which it runs.
    is_open.send(false)?;
    sqlx::query(
        r#"UPDATE "ou_scheduled_job_runs" SET "attempted_at" = "attempted_at" - INTERVAL '2 minutes'"#,
    )
    .execute(&pool)
    .await?;
    run_check_heartbeat(&pool).await?;
    is_open.send(true)?;

    let read = workers::scheduled_job_records(&jobs.runtime, &composition.datastores)
        .read(Utc::now())
        .await
        .map_err(|unread| format!("{unread:?}"))?;
    let findings = scheduled_job_findings(&read, &[], Utc::now(), InstallKind::DockerCompose);
    let name = ou_monitor::incoming_jobs::CHECK_HEARTBEAT;
    assert!(
        !findings
            .iter()
            .any(|finding| finding.sentence.contains(name)),
        "{findings:?}"
    );
    composition.gate.begin_shutdown();
    let _report = tokio::time::timeout(LIMIT, jobs.driver).await???;
    Ok(())
}

/// A server that runs changes no table (#17011). The jobs that look every minute for something to
/// queue asked for the queue's tables and indexes each time, and PostgreSQL locks a table to make
/// an index that is there already.
#[tokio::test]
async fn a_server_that_runs_changes_no_table() -> TestResult {
    logged();
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let composition = composition(&services, &[]).await?;
    let pool = &composition.datastores.postgres;
    workers::ensure_queue(pool).await?;
    let jobs = workers::start(&composition).await?;
    for statement in [
        "CREATE TABLE changes_noted (command text NOT NULL, statement text NOT NULL)",
        "CREATE FUNCTION note_change() RETURNS event_trigger LANGUAGE plpgsql AS $$ BEGIN
           INSERT INTO public.changes_noted VALUES (tg_tag, current_query()); END $$",
        "CREATE EVENT TRIGGER note_change ON ddl_command_start EXECUTE FUNCTION note_change()",
    ] {
        sqlx::query(statement).execute(pool).await?;
    }
    let every_minute = [
        "CloudConnection:ReadDueConnections",
        "CloudStream:ReadDueEventHubs",
        "DeviceManagementConnection:ReadDueConnections",
        "LlmObservability:PullDueConnections",
        "MonitorTemplate:SweepTemplateChanges",
        "NetworkControllerConnection:ReadDueConnections",
    ];
    let queue = PgQueueBackend::new(pool.clone());
    let mut queued = Vec::new();
    for job in every_minute {
        let spec = find_job_spec(job, false).ok_or(job)?;
        let run = json!({ "jobName": job, "isScheduledRun": true, "data": {} });
        let id = queue
            .enqueue(&EnqueueJob::new(spec.queue.as_str(), run))
            .await?;
        queued.push(id.ok_or(job)?);
    }
    // These runs only: the server queues all its jobs of a minute besides.
    tokio::time::timeout(LIMIT, async {
        loop {
            let waiting: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*) FROM "ou_jobs"
                   WHERE "id" = ANY($1) AND "status" IN ('queued', 'running')"#,
            )
            .bind(queued.as_slice())
            .fetch_one(pool)
            .await?;
            if waiting == 0 {
                return Ok::<_, sqlx::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await??;
    let noted: Vec<(String, String)> =
        sqlx::query_as("SELECT command, statement FROM changes_noted")
            .fetch_all(pool)
            .await?;
    assert!(noted.is_empty(), "{noted:?}");

    composition.gate.begin_shutdown();
    let report = tokio::time::timeout(LIMIT, jobs.driver).await???;
    assert!(report.jobs_taken >= every_minute.len() as u64, "{report:?}");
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
    let driver = workers::drive(
        runtime,
        DriverSettings::default(),
        std::future::pending(),
        std::future::pending(),
    );
    let outcome = tokio::time::timeout(LIMIT, driver).await??;
    assert!(
        matches!(outcome, Err(WorkerError::BootGateClosed)),
        "{outcome:?}"
    );
    Ok(())
}

/// The review of a pull request goes on behind the job that began it: a server that stops waits
/// until it is done, or handed back.
#[tokio::test]
async fn the_driver_ends_once_what_its_jobs_left_at_work_is_done() -> TestResult {
    logged();
    let env = EnvSource::from_pairs(Vec::<(String, String)>::new());
    let runtime = Arc::new(WorkerRuntime::in_memory(WorkerConfig::from_env(&env)));
    runtime.open_boot_gate(true, true)?;
    let (done, is_done) = oneshot::channel::<()>();
    let mut driver = workers::drive(
        runtime,
        DriverSettings::default(),
        std::future::ready(()),
        async move {
            let _ = is_done.await;
        },
    );
    let early = tokio::time::timeout(Duration::from_millis(500), &mut driver).await;
    assert!(early.is_err(), "{early:?}");
    done.send(()).map_err(|()| "the driver has ended")?;
    tokio::time::timeout(LIMIT, driver).await???;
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
    assert!(deps.auto_import_rules.is_some());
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
async fn workers_start_with_all_351_core_jobs_and_5_queue_consumers_without_valkey() -> TestResult {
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
    let unported: std::collections::BTreeSet<String> = jobs
        .runtime
        .unported_jobs()
        .iter()
        .map(|job| job.job_name.to_string())
        .collect();
    assert_eq!(
        unported,
        crate::not_ported::not_run_core_jobs(),
        "no core job is unported in single-node mode but those not ported: {info}"
    );
    for queue_name in [
        "MarketingEvent",
        "AuditLogWrite",
        "RecordCreatedFollowUp",
        "AIInvestigation",
        "Telemetry",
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
    let read = workers::scheduled_job_records(&jobs.runtime, &comp.datastores)
        .read(Utc::now())
        .await
        .map_err(|unread| format!("expected readable PG scheduled jobs: {unread:?}"))?;
    assert!(
        !read.jobs.is_empty(),
        "single-node scheduled job history should list registered scheduled jobs"
    );
    comp.gate.begin_shutdown();
    let _report = tokio::time::timeout(LIMIT, jobs.driver).await???;
    Ok(())
}

/// `core_domain::state` wires `AppDatabase::rehash_on_use()` onto `PgCoreStore` so
/// credentials verified during `ENCRYPTION_SECRET` rotation are cleared from
/// `EncryptionSecretPendingRehash` (#14410 F8).
#[tokio::test]
async fn core_domain_wires_rehash_on_use_during_encryption_secret_rotation() -> TestResult {
    logged();
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let comp = composition(
        &services,
        &[
            ("ENCRYPTION_SECRET", "rotated-current-secret"),
            ("ENCRYPTION_SECRET_PREVIOUS", "rotated-previous-secret"),
        ],
    )
    .await?;
    let pool = &comp.datastores.postgres;
    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "EncryptionSecretPendingRehash"
           ("version", "credentialTable", "credentialColumn", "credentialId")
           VALUES (1, 'User', 'password', $1)"#,
    )
    .bind(user_id)
    .execute(pool)
    .await?;

    let signing_key = ou_app::keys::token_signing_key(pool, &comp.env).await?;
    let resolver = ou_app::auth::resolver(
        ou_app::auth::auth_settings(&comp.env, &comp.env_names, &comp.edition),
        pool.clone(),
        comp.datastores.cache.clone(),
        &signing_key,
        None,
    )
    .await?;
    let state = ou_app::core_domain::state(
        &comp.config,
        &comp.env,
        &comp.datastores,
        &comp.database,
        &comp.edition,
        resolver,
        comp.datastores.app_cache(),
    );
    state
        .store
        .mark_password_presented(&user_id.to_string())
        .await;

    let remaining: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "EncryptionSecretPendingRehash" WHERE "credentialId" = $1"#,
    )
    .bind(user_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(
        remaining, 0,
        "core_domain's PgCoreStore must clear EncryptionSecretPendingRehash via RehashOnUse"
    );
    Ok(())
}

/// `AIInsight:ScanForInsights` runs `ou-ai`'s scan in the server's workers (#14466 finding 6):
/// a project's new exception becomes an insight for a person to act on.
#[tokio::test]
async fn the_server_s_ai_insight_scan_files_a_new_exception() -> TestResult {
    logged();
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let mut comp = composition(&services, &[]).await?;
    // Single-node: where the scan stopped is kept in the server's own memory.
    comp.datastores.cache = None;
    let pool = comp.datastores.postgres.clone();
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableExceptionInsights")
           VALUES ($1, 1, 'Insights', $2, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("insights-{project_id}"))
    .execute(&pool)
    .await?;
    let service_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "createdAt")
           VALUES ($1, 1, $2, 'checkout', $3, NOW() - INTERVAL '30 days')"#,
    )
    .bind(service_id)
    .bind(project_id)
    .bind(format!("checkout-{service_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId",
               "message", "exceptionType", "fingerprint", "occuranceCount", "firstSeenAt",
               "lastSeenAt")
           VALUES ($1, 1, $2, $3, 'cart is empty', 'TypeError', 'fp-app', 4,
                   NOW() - INTERVAL '1 hour', NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(service_id)
    .execute(&pool)
    .await?;

    workers::ensure_queue(&pool).await?;
    let jobs = workers::start(&comp).await?;
    let job = workers::AI_INSIGHT_SCAN_JOB_NAME;
    let handler = jobs
        .runtime
        .dictionary()
        .get_handler(job)
        .ok_or("the scan is registered")?;
    handler
        .run(WorkerJobContext::new(
            job,
            QueueName::Worker,
            json!({}),
            JobDeadline::none(),
        ))
        .await?;

    let (insight_type, status, title): (String, String, String) = sqlx::query_as(
        r#"SELECT "insightType", "status", "title" FROM "AIInsight" WHERE "projectId" = $1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(insight_type, "NewException");
    // Found once: noted, until it lasts.
    assert_eq!(status, "Detected");
    assert_eq!(title, "New exception: TypeError: cart is empty in checkout");
    comp.gate.begin_shutdown();
    let _report = tokio::time::timeout(LIMIT, jobs.driver).await???;
    Ok(())
}

/// The reads of the projects' AI connections run in the server's workers with `ou-ai`'s
/// connectors (#14466 finding 3): the schedule queues a due connection's read, and the read of
/// a Cursor team saved without its key fails in the connector's words, never claiming it read.
#[tokio::test]
async fn the_server_s_workers_read_ai_connections() -> TestResult {
    logged();
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let comp = composition(&services, &[]).await?;
    let pool = comp.datastores.postgres.clone();
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'AI', $2)"#,
    )
    .bind(project_id)
    .bind(format!("ai-connections-{project_id}"))
    .execute(&pool)
    .await?;
    let connection_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "LlmObservabilityConnection" (version, "projectId", name, provider, secrets)
           VALUES (1, $1, 'Cursor', 'cursor', '{}') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;

    workers::ensure_queue(&pool).await?;
    let jobs = workers::start(&comp).await?;
    let run = |job: &'static str, payload: serde_json::Value| {
        let handler = jobs.runtime.dictionary().get_handler(job);
        async move {
            handler
                .ok_or("the job is registered")?
                .run(WorkerJobContext::new(
                    job,
                    QueueName::Worker,
                    payload,
                    JobDeadline::none(),
                ))
                .await?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        }
    };
    run("LlmObservability:PullDueConnections", json!({})).await?;
    let queued: Vec<serde_json::Value> =
        sqlx::query_scalar(r#"SELECT "payload" FROM "ou_jobs" WHERE "idempotency_key" = $1"#)
            .bind(format!("llm-connection-pull-{connection_id}"))
            .fetch_all(&pool)
            .await?;
    // The server's own schedule may have queued it as well; it is the same read either way.
    let read = json!({
        "jobName": "LlmObservability:PullConnection",
        "data": { "connectionId": connection_id.to_string() }
    });
    assert!(queued.contains(&read), "{queued:?}");
    run(
        "LlmObservability:PullConnection",
        json!({ "data": { "connectionId": connection_id.to_string() } }),
    )
    .await?;
    let (last_error, last_successful_pull_at): (Option<String>, Option<chrono::DateTime<Utc>>) =
        sqlx::query_as(
            r#"SELECT "lastError", "lastSuccessfulPullAt" FROM "LlmObservabilityConnection"
                WHERE "_id" = $1"#,
        )
        .bind(connection_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(last_error.as_deref(), Some("Admin API key is required."));
    assert_eq!(last_successful_pull_at, None);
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

#[tokio::test]
async fn waiting_workflows_are_requeued_idempotently_on_boot_and_blob_durability_is_checked(
) -> TestResult {
    let empty_env = EnvSource::from_pairs(Vec::<(String, String)>::new());
    assert!(!blob_store_is_explicitly_configured(&empty_env));
    let local_env = EnvSource::from_pairs([("BLOB_STORE_LOCAL_DIR", "/var/lib/oneuptime/blobs")]);
    assert!(blob_store_is_explicitly_configured(&local_env));
    let s3_env = EnvSource::from_pairs([("BLOB_STORE_BACKEND", "s3")]);
    assert!(blob_store_is_explicitly_configured(&s3_env));

    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    workers::ensure_queue(&pool).await?;
    let queue = PgQueueBackend::new(pool.clone());

    let project_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Boot Resume', $1) RETURNING _id"#,
    )
    .bind(format!("boot-resume-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    let workflow_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Workflow" (version, "projectId", name, slug, "isEnabled")
           VALUES (1, $1, 'Sleeping WF', $2, TRUE) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(format!("sleep-wf-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    let log_id = Uuid::new_v4();
    let resume_at = Utc::now() + ChronoDuration::minutes(5);
    sqlx::query(
        r#"INSERT INTO "WorkflowLog" (
               "_id", version, "projectId", "workflowId", "workflowStatus", "logs", "resumeAt", "resumeData"
           ) VALUES ($1, 1, $2, $3, 'Waiting', '', $4, '{"step":"sleep"}'::jsonb)"#,
    )
    .bind(log_id)
    .bind(project_id)
    .bind(workflow_id)
    .bind(resume_at)
    .execute(&pool)
    .await?;

    // First boot scan enqueues the orphaned Waiting workflow once.
    let first = requeue_waiting_workflows_on_boot(&pool, &queue).await?;
    assert_eq!(first, 1);

    // Second boot scan sees the pending job and does not duplicate it.
    let second = requeue_waiting_workflows_on_boot(&pool, &queue).await?;
    assert_eq!(second, 0);

    let queued_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM ou_jobs
           WHERE queue = 'Workflow'
             AND status = 'queued'
             AND payload->'data'->>'workflowLogId' = $1"#,
    )
    .bind(log_id.to_string())
    .fetch_one(&pool)
    .await?;
    assert_eq!(queued_count, 1);
    Ok(())
}

/// OneUptime Health names each queue whose jobs wait, how long they have, and who should take
/// them on this install: here the server that answers, whose own workers have stopped.
#[test]
fn health_names_the_queues_that_wait_and_who_should_take_their_jobs() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let server = server(&services, "default", "all").await?;
        let pool = &server.datastores.postgres;
        let running = booted(&server).await?;
        let routes = running.router();
        let cookie = master_admin_cookie(pool, &server.env).await?;
        server.gate.begin_shutdown();
        // Workers count as there until they have signed off, the last thing they do.
        let stopped = running.drain_background_tasks(LIMIT).await;
        assert!(stopped.workers_finished, "{stopped:?}");
        sqlx::query(
            r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "available_at")
               VALUES ('WorkerCritical', '{}', 'queued', NOW() - INTERVAL '20 minutes'),
                      ('incoming-email', '{}', 'queued', NOW() - INTERVAL '90 minutes')"#,
        )
        .execute(pool)
        .await?;
        let said = |health: &Value, id: &str| -> Option<[String; 3]> {
            let finding = health["findings"]
                .as_array()?
                .iter()
                .find(|finding| finding["id"] == id)?;
            Some(
                ["level", "sentence", "fixSentence"]
                    .map(|key| finding[key].as_str().unwrap_or_default().to_string()),
            )
        };

        let health = health_that_finds(&routes, &cookie, &["no-queue-workers"]).await?;
        let [level, sentence, fix] =
            said(&health, "no-queue-workers").ok_or("no finding of the queues' workers")?;
        assert_eq!(level, "fix");
        assert!(
            sentence.starts_with(
                "No server takes jobs from these queues: WorkerCritical, WorkerNotifications, Worker, RecordCreatedFollowUp, MonitorIngest"
            ) && sentence
                .ends_with(". On-call paging, escalations and heartbeat checks are not running."),
            "{sentence}"
        );
        assert_eq!(fix, catalogue().word("noQueueWorkersFix.worksHere"));

        // Workers take the jobs again, and are behind.
        PgJobQueue::new(pool.clone())
            .heartbeat_queue_workers(
                &MONITORED_QUEUES,
                "another-worker",
                None,
                Duration::from_secs(90),
            )
            .await?;
        let behind = [
            "queue-backlog-WorkerCritical",
            "queue-backlog-MonitorIngest",
        ];
        let health = health_that_finds(&routes, &cookie, &behind).await?;
        assert_eq!(said(&health, "no-queue-workers"), None);
        // The PostgreSQL all tests share may be near its limit just now.
        let first = if said(&health, "postgres-connections").is_some() {
            "queueBacklogFix.postgresFirst"
        } else {
            "queueBacklogFix.worksHere"
        };
        for (id, level, sentence) in [
            (
                behind[0],
                "warn",
                "The oldest job in the WorkerCritical queue has waited 20 minutes (",
            ),
            (
                behind[1],
                "fix",
                "The oldest job in the MonitorIngest queue has waited 1 hour (",
            ),
        ] {
            let [said_level, said_sentence, fix] = said(&health, id).ok_or(id)?;
            assert_eq!(said_level, level, "{id}");
            assert!(said_sentence.starts_with(sentence), "{said_sentence}");
            assert_eq!(fix, catalogue().word(first), "{id}");
        }
        Ok(())
    })
}
