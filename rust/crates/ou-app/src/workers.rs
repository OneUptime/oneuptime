//! The background jobs (`ou_workers`): Node's queue workers and cron jobs,
//! on Node's queues and schedules in PostgreSQL (#14114), as the Node app's
//! Workers feature set runs them on BullMQ.
//!
//! They start once the boot's steps are done, with the executors of the
//! jobs ported to Rust: the others are neither scheduled nor taken, and
//! `/api/runtime-info` names them (`unportedJobs`). They are worked until
//! the server begins to shut down (the binary turns the runtime's gate to
//! `ShuttingDown`); then no job is taken, and the running ones are drained
//! for as long as the process lives: a job still running when it ends goes
//! back to its queue at the next stalled-job check, as a Node worker's does.
//!
//! Not there yet: the scheduled runs' history, which OneUptime Health reads,
//! is kept in this process (`InMemoryRunRecorder`) until `ValkeyRunRecorder`
//! can share Valkey's client.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use ou_db_pg::server_products::ServerProducts;
use ou_frontend_host::spa::ProductBrandingProvider;
use ou_runtime::{GateState, StartupGate};
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::execution::{InMemoryRunRecorder, NoopBootMigrationHooks, PgCronLeaseStore};
use ou_workers::owner_dispatch::{
    all_owner_notification_jobs, OwnerNotificationDispatcher, OwnerProductGate, PgOwnerProbeRunner,
};
use ou_workers::{
    register_executors, BrandingSource, DriverSettings, ExecutorDeps, OneUptimeBranding,
    PgProcessRegistry, PgQueueBackend, WorkerConfig, WorkerError, WorkerRunReport, WorkerRuntime,
};
use sqlx::PgPool;
use tokio::task::JoinHandle;

use crate::enterprise::EnterpriseBranding;
use crate::features::Composition;
use crate::health;

/// How often the workers look whether the server has begun to shut down.
const SHUTDOWN_LOOK_EVERY: Duration = Duration::from_millis(250);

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

/// Starts the background jobs of `composition`'s server, on its PostgreSQL
/// job queue (its tables made: [`ensure_queue`]) and sharing `valkey` with
/// every replica: the catalog with the ported jobs' executors (their
/// schedules claimed, and the jobs that run as the server starts queued
/// once however many replicas start), the boot, and the driver, which works
/// them until the server begins to shut down.
pub async fn start(
    composition: &Composition,
    valkey: Arc<ValkeyCacheBackend>,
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
    let cache: Arc<dyn CacheBackend> = valkey.clone();
    let runtime = Arc::new(WorkerRuntime::new(
        config,
        Arc::new(queue),
        Arc::new(PgCronLeaseStore::new(pool.clone())),
        Arc::clone(&cache),
        Arc::new(PgProcessRegistry::new(pool.clone())),
        // Until ValkeyRunRecorder can share Valkey's client
        // (ValkeyCacheBackend::client(), the workers agent's next wave).
        Arc::new(InMemoryRunRecorder::new()),
        Arc::new(OwnerNotificationDispatcher::new(
            all_owner_notification_jobs(),
            Arc::new(PgOwnerProbeRunner::new(pool.clone())),
            Arc::new(ServerProductsGate(server_products)),
        )),
    ));
    let deps = executor_deps(composition, valkey, announces);
    let mut executors = DomainExecutorRegistry::ported_only();
    register_executors(&mut executors, &deps);
    ou_domain_incidents::register_executors(&mut executors, &deps);
    ou_domain_core::register_executors(&mut executors, &deps);
    ou_telemetry_jobs::register_executors(&mut executors, &deps);
    runtime.init_catalog(executors).await.map_err(not_started)?;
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
/// PostgreSQL, records' service and ClickHouse, `valkey` (as the shared
/// cache and as itself), the name the product goes by, the server's
/// environment and whether it bills its projects. Cache generations are
/// announced through `valkey` where `announces`.
pub fn executor_deps(
    composition: &Composition,
    valkey: Arc<ValkeyCacheBackend>,
    announces: bool,
) -> ExecutorDeps {
    let cache: Arc<dyn CacheBackend> = valkey.clone();
    let branding: Arc<dyn BrandingSource> = match composition.edition.module() {
        Some(module) => Arc::new(EnterpriseBranding(Arc::clone(module))),
        None => Arc::new(OneUptimeBranding),
    };
    let deps = ExecutorDeps::new(
        composition.datastores.postgres.clone(),
        composition.database.service(),
        cache,
    )
    .with_clickhouse(composition.datastores.clickhouse.clone())
    .with_valkey(Arc::clone(&valkey))
    .with_branding(branding)
    .with_env(composition.env.clone())
    .with_billing_enabled(crate::billing_enabled(&composition.env));
    if announces {
        deps.with_pubsub(valkey)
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
