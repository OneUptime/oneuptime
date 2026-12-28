//! Each feature set's routers, at Node's paths, in Node's order
//! (`packages/App/Index.ts`): one function per feature set in
//! [`FEATURE_SETS`], each mounting what has real stores and naming, for the
//! rest, the store it lacks. When a crate gains its PostgreSQL store, its
//! feature set's function builds the state on it and mounts the router in
//! place of the [`Builder::lacks`] line.
//!
//! They are mounted by the boot's last step ([`Routes::step`]), once the
//! schema migrations have run and the installation's token signing key is
//! loaded, as Node mounts them after `loadTokenSigningKey`: the identity
//! routes sign with it, and the cluster key is derived from it.
//!
//! Node tries its routers in the order it registered them, and a request
//! none takes falls to the frontends and then to `addDefaultRoutes`' 404.
//! Here the routers are merged, the frontends answer what none of them
//! takes (a route that has the path but not the method included, as
//! Express calls `next()` there), and [`crate::http::not_found`] what the
//! frontends do not.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{ConnectInfo, Request};
use axum::http::uri::PathAndQuery;
use axum::http::{HeaderMap, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, get_service};
use axum::{Json, Router};
use ou_admin::admin_log_level::{DynamicLogLevelController, RaisedLogsOf};
use ou_admin::delivery_ledger::{self, DeliveryLedger};
use ou_admin::process_registry;
use ou_admin::{fleet_logs, fleet_processes, instance_changes};
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_base_api::{attach_permission_hash_headers, AuthResolver, PgAuthResolver};
use ou_config::{AppConfig, EnvSource, FeatureSet};
use ou_ingest::rum_metrics::RumMetrics;
use ou_mcp::event_broadcaster::McpEventBroadcaster;
use ou_mcp::RouterApiClient;
use ou_monitor::history::MONITOR_METRIC_TABLE;
use ou_monitor::incoming_jobs::{queue_jobs_of_left_waiting, PgMonitorIngestQueueSink};
use ou_notifications::sending_health::forget_what_other_settings_showed;
use ou_runtime::log_level::services_of;
use ou_runtime::{GracefulShutdownBudget, StartupGate};
use ou_telemetry::{OtlpIngestService, ProductionOtlpRuntime};
use ou_workers::waiting_telemetry::Telling;
use ou_workers::{
    build_metrics_router, PgQueueBackend, QueueBacklogProvider, WorkerConfig, WorkerError,
    WorkerQueueBacklog, WorkerRunReport, WorkerRuntime,
};
use serde_json::{json, Value};
use tokio::sync::{watch, Mutex, OnceCell};
use tokio::task::JoinHandle;
use tower::ServiceExt;

use crate::assets::VendorAssets;
use crate::boot::BootStep;
use crate::cache_copy::CacheCopy;
use crate::database::AppDatabase;
use crate::datastores::Datastores;
use crate::edition::Edition;
use crate::enterprise::EnterpriseContext;
use crate::frontend::FrontendHost;
use crate::valkey_copy::ValkeyCopy;
use crate::written_behind::{WrittenBehind, HANDED_ON_WITHIN};
use crate::{auth, http, ingest, keys, realtime, workers, AppFiles};

/// What the feature sets are built from.
#[derive(Debug)]
pub struct Context<'a> {
    /// The role and its settings.
    pub config: &'a AppConfig,
    /// The environment.
    pub env: &'a EnvSource,
    /// The names in the environment.
    pub env_names: &'a [String],
    /// Where the image keeps the files the app serves.
    pub files: &'a AppFiles,
    /// The datastores.
    pub datastores: &'a Datastores,
    /// The key the installation signs its tokens with.
    pub signing_key: &'a TokenSigningKey,
    /// The config every `PgService` is built from, and the service the
    /// stores share.
    pub database: &'a AppDatabase,
    /// The edition the server runs.
    pub edition: &'a Edition,
    /// Who a request is: the one resolver every router that tells callers
    /// apart shares.
    pub auth: &'a Arc<PgAuthResolver>,
    /// The runtime's gate, which says when the server stops.
    pub gate: &'a StartupGate,
    /// The background jobs, running, for a role that runs them.
    pub workers: Option<&'a Arc<WorkerRuntime>>,
    /// The `/realtime` socket's routes, listening to the bus (Valkey pub/sub or
    /// single-node Tokio broadcast).
    pub realtime: Option<&'a Router>,
    /// The production OTLP HTTP/gRPC runtime, started with background WAL flushing
    /// and queue-shedder refreshes when Telemetry is enabled.
    pub otlp: Option<&'a Arc<ProductionOtlpRuntime>>,
    /// What the recorders' ingest writes to the metric store of RUM applications,
    /// its minutes written as they end, when Telemetry is enabled.
    pub rum_metrics: Option<&'a Arc<RumMetrics>>,
    /// The shared MCP closed-loop event broadcaster wired to Valkey cache & Pub/Sub (`#13949`).
    pub mcp_broadcaster: Option<&'a Arc<McpEventBroadcaster>>,
    /// The log levels raised for a while from the Admin Dashboard, read every 10
    /// seconds and applied to this process's logs (#12835).
    pub log_levels: &'a Arc<DynamicLogLevelController>,
    /// The pending migrations, run as this server's start runs them, where
    /// it applies them as it starts.
    pub migrations: Option<&'a ou_admin::health_actions::MigrationsRunner>,
    /// Shared incoming-request Valkey/in-memory stores (`#14207`).
    pub incoming_request_stores: Option<&'a ingest::IncomingRequestStores>,
    /// The MQTT broker of this process, when Telemetry is enabled: the same over TCP and over
    /// WebSocket, so a device is known by its client id whichever way it connects.
    pub mqtt_broker: Option<&'a Arc<ingest::MqttBroker>>,
}

/// What the feature sets are built from, kept until the boot mounts them.
#[derive(Debug, Clone)]
pub struct Composition {
    /// The role and its settings.
    pub config: AppConfig,
    /// The environment.
    pub env: EnvSource,
    /// The names in the environment.
    pub env_names: Vec<String>,
    /// Where the image keeps the files the app serves.
    pub files: AppFiles,
    /// The datastores.
    pub datastores: Datastores,
    /// The config every `PgService` is built from, and the shared service.
    pub database: AppDatabase,
    /// The edition the server runs, decided as it booted.
    pub edition: Edition,
    /// The runtime's gate, which the binary turns to `ShuttingDown` as the
    /// server begins to shut down: the background jobs stop at it.
    pub gate: StartupGate,
    /// What the boot's tries started.
    pub started: Started,
    /// The pending migrations, run as this server's start runs them, where
    /// it applies them as it starts: OneUptime Health runs them again.
    pub migrations: Option<ou_admin::health_actions::MigrationsRunner>,
}

/// The most of the shutdown budget that saying this process stops may take.
const PROCESS_STOP_RECORD_BUDGET: Duration = Duration::from_millis(1500);
/// How long the last warnings and errors of a stop may take to reach Valkey, though the drain
/// used up its budget.
const LAST_LOG_LINES_BUDGET: Duration = Duration::from_millis(500);
/// The most of it that ending the MQTT connections may take.
const MQTT_CLOSE_BUDGET: Duration = Duration::from_secs(2);

/// Reserve kept from the overall shutdown budget for flushing OTLP WAL batches
/// to ClickHouse after queue workers finish draining (`#14396`).
const OTLP_FLUSH_RESERVE: Duration = Duration::from_secs(5);

/// The time a server that stops has for telling the others of what it leaves to be stored.
const TOLD_WITHIN: Duration = Duration::from_secs(2);

/// Outcome of draining background worker and OTLP tasks during graceful shutdown (`#14396`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BackgroundDrainReport {
    /// Whether a worker driver task was present and awaited.
    pub workers_awaited: bool,
    /// Whether the worker driver finished within the shutdown budget.
    pub workers_finished: bool,
    /// Jobs still running when the worker drain budget expired.
    pub workers_unfinished: Vec<String>,
    /// Whether OTLP background tasks (WAL flusher and shedder refresher) were present.
    pub otlp_awaited: bool,
    /// Whether every OTLP background task finished flushing within the shutdown budget.
    pub otlp_finished: bool,
}

/// Background task handles that must drain before the process exits (`#14396`).
#[derive(Debug, Default)]
struct BackgroundHandles {
    worker_driver: Option<JoinHandle<Result<WorkerRunReport, WorkerError>>>,
    otlp_shutdown: Option<watch::Sender<bool>>,
    otlp_tasks: Vec<JoinHandle<()>>,
    /// The raised log levels' refresh, every 10 seconds: stopped as the server
    /// stops, since it has nothing to finish.
    log_level_refresh: Option<JoinHandle<()>>,
    /// What is written to ClickHouse behind the requests and checks that made it.
    written_behind: Option<WrittenBehind>,
    /// Tells the other servers how long telemetry waits in this one's log, and what its checks
    /// measured (#18654).
    log_telling: Option<Telling>,
    checks_telling: Option<Telling>,
    /// The copy of what a server without Valkey counts, written last.
    cache_copy: Option<CacheCopy>,
    /// The copy of what a server with a Valkey counts there.
    valkey_copy: Option<ValkeyCopy>,
}

impl Drop for BackgroundHandles {
    fn drop(&mut self) {
        // If dropped without an explicit `drain_background_tasks` call (e.g. in
        // tests), signal OTLP tasks to flush and exit rather than leaking.
        if let Some(tx) = self.otlp_shutdown.take() {
            let _ = tx.send(true);
        }
        if let Some(refresh) = self.log_level_refresh.take() {
            refresh.abort();
        }
    }
}

/// What the boot's tries started, kept across them: a try that fails after
/// one of these started does not start it again, as Node's boot is one try.
#[derive(Debug, Clone, Default)]
pub struct Started {
    /// The Enterprise module's `init`, run (Node's `EnterpriseLoader.load`).
    enterprise: OnceCell<()>,
    /// The resolver, hearing the access changes other servers announce.
    auth: OnceCell<Arc<PgAuthResolver>>,
    /// The `/realtime` socket's routes, hearing the bus; `None` without one.
    realtime: OnceCell<Option<Router>>,
    /// What every role shares ([`SharedWiring`]), made before the background jobs start.
    shared: OnceCell<Arc<SharedWiring>>,
    /// The background jobs, running; `None` for a role without them, or
    /// without a Valkey.
    workers: OnceCell<Option<Arc<WorkerRuntime>>>,
    /// The MCP closed-loop event broadcaster listening on Valkey Pub/Sub (`#13949`).
    mcp_broadcaster: OnceCell<Option<Arc<McpEventBroadcaster>>>,
    /// The production OTLP HTTP/gRPC runtime, with background WAL flusher
    /// and queue-shedder refresher running; `None` in a process that neither takes
    /// telemetry nor runs jobs.
    otlp: OnceCell<Option<Arc<ProductionOtlpRuntime>>>,
    /// The per-minute counts of the RUM applications, written as each minute
    /// ends and, all of them, as the server stops; `None` without Telemetry.
    rum_metrics: OnceCell<Option<Arc<RumMetrics>>>,
    /// The production MQTT v3.1.1 broker backed by PostgreSQL ingestion keys
    /// and the shared [`OtlpIngestService`]; `None` without Telemetry (`#14435`).
    mqtt_broker: OnceCell<Option<Arc<ingest::MqttBroker>>>,
    /// Retained background worker driver and OTLP flusher handles drained on shutdown (`#14396`).
    background: Arc<Mutex<BackgroundHandles>>,
    /// One-time boot synchronization of custom role permission copies (`#14487`).
    custom_roles_synced: OnceCell<()>,
    /// What the server's channels learned with settings it no longer sends with, forgotten once
    /// (#17970).
    sending_health_is_of_these_settings: OnceCell<()>,
    /// The log levels raised from the Admin Dashboard, read now and every 10
    /// seconds from then on (Node's `RaisedLogLevelStore.start`).
    log_levels: OnceCell<Arc<DynamicLogLevelController>>,
    /// Shared cache-generation Pub/Sub subscriber (`oneuptime:cache-generations:bump`, #14065).
    cache_generations_pubsub: OnceCell<()>,
    /// What this process keeps of incoming requests (`#14207`).
    incoming_request_stores: OnceCell<ingest::IncomingRequestStores>,
    /// What the process before this one counted, taken back, and copied from then on.
    cache_copy: OnceCell<()>,
    /// What an older release kept in Valkey alone, moved to PostgreSQL behind the start (#18722).
    left_in_valkey: OnceCell<()>,
}

impl Composition {
    /// The feature sets' routers, with the installation's signing key and
    /// the resolver that signs with it; the `/realtime` socket; and the
    /// background jobs, started for a role that runs them.
    pub async fn mount(&self) -> Result<(Router, FeatureMounts), String> {
        let signing_key = keys::token_signing_key(&self.datastores.postgres, &self.env).await?;
        let hooked = self.database.config().hooks.table_names();
        tracing::info!(tables = ?hooked, "the models' hooks are registered");
        workers::ensure_queue(&self.datastores.postgres).await?;
        self.started
            .cache_copy
            .get_or_init(|| self.go_on_counting())
            .await;
        self.started
            .left_in_valkey
            .get_or_init(|| async {
                if let Some(left) = self.datastores.left_in_valkey.clone() {
                    tokio::spawn(left.finish(self.gate.clone()));
                }
            })
            .await;
        self.started
            .custom_roles_synced
            .get_or_init(|| async {
                if let Err(err) = ou_model_hooks::custom_role_sync::sync_all_custom_roles(
                    &self.datastores.postgres,
                )
                .await
                {
                    tracing::warn!(
                        error = %err,
                        "startup custom role permission sync failed; continuing boot"
                    );
                }
            })
            .await;
        self.started
            .sending_health_is_of_these_settings
            .get_or_init(|| async {
                let pool = &self.datastores.postgres;
                if let Err(error) = forget_what_other_settings_showed(pool, &self.env).await {
                    tracing::warn!(
                        %error,
                        "Could not forget what the server's channels learned with other settings; the check of its credentials does it."
                    );
                }
            })
            .await;
        // Node's EnterpriseLoader.load: the Enterprise module readies itself
        // once, before the session checks, the live updates, the background
        // jobs and the routes start.
        let module = self.edition.module();
        let enterprise = EnterpriseContext::of_composition(self, &signing_key);
        self.started
            .enterprise
            .get_or_init(|| async {
                crate::enterprise::init(module, &enterprise).await.ok();
                if let Some(licensing) = crate::enterprise::licensing(module, &enterprise) {
                    self.database.set_licensing(licensing);
                }
                if let Some(provider) = crate::enterprise::billing_provider(module, &enterprise) {
                    self.database.set_billing_provider(provider);
                }
            })
            .await;
        // A playbook step's approval buttons are signed under the installation's key.
        self.database
            .set_approval_signing_key(signing_key.active_key());
        let session_lengths = crate::enterprise::session_lengths(module, &enterprise);
        self.started
            .cache_generations_pubsub
            .get_or_init(|| async {
                if let Err(error) = ou_cache::generations::connect_pubsub_subscriber(
                    self.datastores.pubsub_backend(),
                )
                .await
                {
                    tracing::debug!(
                        %error,
                        "CacheGenerations: process-wide Pub/Sub subscribe failed, falling back to 1 s polling"
                    );
                }
            })
            .await;
        let auth = self
            .started
            .auth
            .get_or_try_init(|| async {
                let settings = auth::auth_settings(&self.env, &self.env_names, &self.edition);
                let postgres = self.datastores.postgres.clone();
                let cache = Some(self.datastores.app_cache());
                let resolver = auth::resolver(
                    settings,
                    postgres,
                    cache,
                    &signing_key,
                    session_lengths.clone(),
                )
                .await?;
                // The models' hooks announce the access changes they make
                // through it, as Node's services announce theirs.
                self.database.access_changes().relay_to(resolver.clone());
                self.database.permissions().relay_to(resolver.clone());
                Ok::<_, String>(resolver)
            })
            .await?;
        // The log level a master admin raised for a while for this kind of
        // service (#12835): read now and every 10 seconds, so it takes effect
        // without a restart, and goes back by itself - which Instance Logs
        // says, once, written by whichever process saw it go first.
        let log_levels = self
            .started
            .log_levels
            .get_or_init(|| async {
                let controller = Arc::new(
                    self.log_level_controller()
                        .with_instance_logs(self.datastores.postgres.clone()),
                );
                let refresh = tokio::spawn(
                    Arc::clone(&controller).refresh_every(Some(self.datastores.cache_backend())),
                );
                let mut background = self.started.background.lock().await;
                background.log_level_refresh = Some(refresh);
                background.written_behind = Some(WrittenBehind {
                    clickhouse: self.datastores.clickhouse.clone(),
                    metrics: self.database.metrics_behind(),
                    arrivals: self.database.security_data_arrivals(),
                    postgres: self.datastores.postgres.clone(),
                });
                background.checks_telling = Some(Telling::of_checks(
                    self.datastores.postgres.clone(),
                    self.datastores.clickhouse.clone(),
                    MONITOR_METRIC_TABLE,
                ));
                controller
            })
            .await;
        let realtime = self
            .started
            .realtime
            .get_or_try_init(|| async {
                match self.database.realtime_bus() {
                    Some(bus) => realtime::router_with_session_lengths(
                        self,
                        &signing_key,
                        auth,
                        bus,
                        session_lengths.clone(),
                    )
                    .await
                    .map(Some),
                    None => Ok(None),
                }
            })
            .await?;
        // The telemetry pipeline before the workers, so what their jobs bring goes through it: what
        // is read of a cloud's metrics (#14927), and what the probes collect (#18216).
        let otlp = self
            .started
            .otlp
            .get_or_try_init(|| self.start_otlp(&signing_key))
            .await?
            .as_ref()
            .filter(|_| self.takes_telemetry());
        let incoming_request_stores = self.incoming_request_stores().await;
        // What the models' hooks, the jobs and OneUptime AI reach: the same in every role, and in
        // place before a job runs.
        let shared = self
            .started
            .shared
            .get_or_init(|| async {
                Arc::new(SharedWiring::build(WiringParts::of_composition(
                    self,
                    &signing_key,
                    auth,
                )))
            })
            .await;
        let background_jobs = self
            .started
            .workers
            .get_or_try_init(|| async {
                if self.config.enabled_features.contains(&FeatureSet::Workers) {
                    let jobs = workers::start_with(self, auth, &signing_key, shared).await?;
                    self.started.background.lock().await.worker_driver = Some(jobs.driver);
                    Ok::<_, String>(Some(jobs.runtime))
                } else {
                    Ok(None)
                }
            })
            .await?;
        let mcp_broadcaster = self
            .started
            .mcp_broadcaster
            .get_or_try_init(|| async {
                if self.config.enabled_features.contains(&FeatureSet::Mcp) {
                    let broadcaster = Arc::new(crate::ai_events::broadcaster(
                        &self.config,
                        &self.env,
                        &self.datastores,
                    ));
                    if let Err(err) = broadcaster.start_pubsub_listener().await {
                        tracing::warn!(error = %err, "failed to start MCP Pub/Sub listener");
                    }
                    Ok::<_, String>(Some(broadcaster))
                } else {
                    Ok(None)
                }
            })
            .await?;
        let rum_metrics = self
            .started
            .rum_metrics
            .get_or_init(|| async {
                let metrics = Arc::new(ingest::rum_metrics(&self.datastores, otlp?));
                let mut background = self.started.background.lock().await;
                let shutdown = background.otlp_shutdown.as_ref()?.subscribe();
                let writing = tokio::spawn(Arc::clone(&metrics).run(shutdown));
                background.otlp_tasks.push(writing);
                Some(metrics)
            })
            .await;
        let mut context = Context {
            config: &self.config,
            env: &self.env,
            env_names: &self.env_names,
            files: &self.files,
            datastores: &self.datastores,
            signing_key: &signing_key,
            database: &self.database,
            edition: &self.edition,
            auth,
            gate: &self.gate,
            workers: background_jobs.as_ref(),
            realtime: realtime.as_ref(),
            otlp,
            rum_metrics: rum_metrics.as_ref(),
            mcp_broadcaster: mcp_broadcaster.as_ref(),
            log_levels,
            migrations: self.migrations.as_ref(),
            incoming_request_stores: Some(&incoming_request_stores),
            mqtt_broker: None,
        };
        let mqtt_broker = self
            .started
            .mqtt_broker
            .get_or_try_init(|| async {
                if self.takes_telemetry() {
                    Ok::<_, String>(Some(ingest::build_mqtt_broker(&context)))
                } else {
                    Ok(None)
                }
            })
            .await?;
        context.mqtt_broker = mqtt_broker.as_ref();
        Ok(mount_with(&context, Some(Arc::clone(shared))))
    }

    /// Whether this process takes telemetry itself, over its routes and its ports.
    fn takes_telemetry(&self) -> bool {
        self.config
            .enabled_features
            .contains(&FeatureSet::Telemetry)
    }

    /// The telemetry pipeline, running, of a process that takes telemetry or whose jobs bring some.
    /// One that only runs jobs goes on without it where it cannot start, as these jobs page people.
    async fn start_otlp(
        &self,
        signing_key: &TokenSigningKey,
    ) -> Result<Option<Arc<ProductionOtlpRuntime>>, String> {
        let takes_telemetry = self.takes_telemetry();
        if !takes_telemetry && !self.config.enabled_features.contains(&FeatureSet::Workers) {
            return Ok(None);
        }
        match self.run_otlp(signing_key).await {
            Ok(runtime) => Ok(Some(runtime)),
            Err(error) if takes_telemetry => Err(error),
            Err(error) => {
                tracing::error!(
                    "What this process's jobs bring, such as the probes' collections, is stored without the projects' rules, retention and inventory: {error}"
                );
                Ok(None)
            }
        }
    }

    async fn run_otlp(
        &self,
        signing_key: &TokenSigningKey,
    ) -> Result<Arc<ProductionOtlpRuntime>, String> {
        let runtime = Arc::new(ingest::build_otlp_runtime_for_composition(
            self,
            signing_key,
        )?);
        // Through the telemetry writers when TELEMETRY_WRITER_URL names them (#14694).
        let delivery = ingest::wal_delivery_client(self, signing_key)?;
        // What ClickHouse did not take as this process stops goes to another replica, when
        // TELEMETRY_WAL_HANDOFF_URL names them (#14872).
        if let Some(handoff) = ingest::wal_handoff(self, signing_key)? {
            runtime.service.wal_writer.set_handoff(handoff);
        }
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let handles = runtime.spawn_background_tasks(delivery, shutdown_rx);
        let mut background = self.started.background.lock().await;
        background.otlp_shutdown = Some(shutdown_tx);
        background.otlp_tasks = handles;
        background.log_telling = Some(ingest::tell_of_log(&self.datastores.postgres, &runtime));
        Ok(runtime)
    }

    /// The raised log levels of this process ([`log_level_controller`]).
    fn log_level_controller(&self) -> DynamicLogLevelController {
        log_level_controller(&self.config, &self.env)
    }

    /// What this process keeps of incoming requests (`#14207`). Requests an earlier one left
    /// waiting get a job before the first new one is taken.
    pub(crate) async fn incoming_request_stores(&self) -> ingest::IncomingRequestStores {
        self.started
            .incoming_request_stores
            .get_or_init(|| async {
                let stores = ingest::IncomingRequestStores::for_datastores(&self.datastores);
                let pool = &self.datastores.postgres;
                let queue = PgMonitorIngestQueueSink::new(pool.clone());
                if let Err(error) =
                    queue_jobs_of_left_waiting(&stores.pending, pool, &queue).await
                {
                    tracing::error!(
                        %error,
                        "Could not look for incoming requests that wait without a job. The next check of the heartbeats looks again."
                    );
                }
                stores
            })
            .await
            .clone()
    }

    /// The [`OtlpIngestService`] of this process, once it runs: what its routes and ports take
    /// and what its jobs bring goes through the same one.
    pub fn otlp_service(&self) -> Option<Arc<OtlpIngestService>> {
        self.started
            .otlp
            .get()
            .and_then(|slot| slot.as_ref())
            .map(|runtime| Arc::clone(&runtime.service))
    }

    /// The shared production [`ingest::MqttBroker`], once Telemetry has mounted
    /// (used by `oneuptime` to serve the standalone MQTT TCP listener on the
    /// exact same [`OtlpIngestService`] as OTLP over HTTP/gRPC, `#14435`).
    pub fn mqtt_broker(&self) -> Option<Arc<ingest::MqttBroker>> {
        self.started
            .mqtt_broker
            .get()
            .and_then(|slot| slot.as_ref())
            .map(Arc::clone)
    }

    /// Awaits the worker driver and flushes OTLP telemetry WAL tasks within
    /// `budget` after `self.gate.begin_shutdown()` has been called (`#14396`).
    pub async fn drain_background_tasks(&self, budget: Duration) -> BackgroundDrainReport {
        drain_handles(&self.started.background, budget).await
    }

    /// Goes on with what was counted before this process, in another cache too, and copies what is
    /// counted now (#17579, #18704).
    async fn go_on_counting(&self) {
        let gate = self.gate.clone();
        let stop = async move { gate.wait_for_shutdown().await };
        let valkey_copy = self.datastores.valkey_copy(&self.env);
        if let Some(copy) = self.datastores.cache_copy(&self.env) {
            if let Some(left_running) = valkey_copy {
                left_running.write_for_a_server_without_it().await;
            }
            copy.take_back().await;
            self.started.background.lock().await.cache_copy = Some(copy.clone());
            tokio::spawn(copy.keep_up(stop));
        } else if let Some(copy) = valkey_copy {
            copy.take_back().await;
            self.started.background.lock().await.valkey_copy = Some(copy.clone());
            tokio::spawn(copy.keep_up(stop));
        }
    }

    /// Says that this process runs, once its routes are mounted, as Node's
    /// `packages/App/Index.ts` does: in the server's cache, with its role, its host and
    /// its release, every minute until it begins to shut down
    /// (`FleetProcessRegistry.start`), which OneUptime Health > Running
    /// processes lists; and in the change log, with the version it changed
    /// to (`InstanceChangeRecorder.recordProcessStarted`). Neither waits, and
    /// neither can fail the boot. From here on its log says, too, what stops
    /// with the license and what resumes.
    fn say_it_runs(&self) {
        let gate = self.gate.clone();
        crate::licensing::watch(
            self.edition.is_enterprise(),
            crate::billing_enabled(&self.env),
            self.database.licensing(),
            self.datastores.postgres.clone(),
            async move { gate.wait_for_shutdown().await },
        );
        let app_role = self.config.role.as_str();
        let report = fleet_processes::FleetProcessReport {
            role: fleet_processes::fleet_role_of_app_role(app_role).to_string(),
            hostname: fleet_processes::machine_hostname(),
            version: Some(app_version(&self.env)),
            git_sha: self.env.get_non_empty("GIT_SHA"),
            started_at: Some(chrono::Utc::now()),
        };
        let cache = self.datastores.app_cache();
        let gate = self.gate.clone();
        tokio::spawn(fleet_processes::report_fleet_process(
            Arc::clone(&cache),
            fleet_processes::FLEET_PROCESSES_KEY.to_string(),
            report.clone(),
            async move { gate.wait_for_shutdown().await },
        ));
        // And the ledger every message it sends is counted in, for
        // OneUptime Health > Delivery (#14868): in a server process alone,
        // as its record.
        if process_registry::records_itself() {
            delivery_ledger::install(DeliveryLedger::new(Arc::clone(&cache)));
            // And its warnings and errors, for Diagnostic Logs to show every process's
            // (`FleetLogStream.start`, #16999). A server without Valkey is one process, which
            // shows its own.
            if let Some(valkey) = self.datastores.cache.clone() {
                fleet_logs::start(fleet_logs::FleetLogSender::new(
                    valkey,
                    ou_runtime::fleet_logs::this_process(),
                    &report.role,
                    &report.hostname,
                ));
            }
        }
        // And the writes PostgreSQL refuses it for its full disk, for
        // OneUptime Health to say on every process (#12766).
        ou_db_pg::disk_full_writes::install(self.datastores.cache_backend());
        // And the inserts ClickHouse refuses it for a reason no retry gets
        // past, by table and reason (#12765).
        ou_admin::clickhouse_insert_refusals::install(Arc::clone(&cache));
        // And its own record, as Node's `ProcessRegistry.start` (#14998): its
        // view every ten seconds, which Health > Processes lists, and how
        // each of its boots ended.
        let gate = self.gate.clone();
        process_registry::start(
            process_registry::ProcessRegistry::new(
                process_registry::ProcessIdentity::new(
                    app_role,
                    &app_version(&self.env),
                    &self.env,
                    ou_admin::own_work::process_started_at(),
                ),
                process_registry::process_config(&self.env),
                cache,
                process_registry::ProcessRegistryKeys::default(),
            ),
            async move { gate.wait_for_shutdown().await },
        );
        let pool = self.datastores.postgres.clone();
        let role = app_role.to_string();
        let version = app_version(&self.env);
        tokio::spawn(async move {
            instance_changes::record_process_started(
                &pool,
                &role,
                &report.hostname,
                &version,
                chrono::Utc::now(),
            )
            .await;
        });
    }
}

/// The feature sets' routes, once the boot has mounted them.
#[derive(Debug, Clone)]
pub struct Routes {
    mounted: watch::Sender<Option<(Router, Arc<FeatureMounts>)>>,
    otlp_service: watch::Sender<Option<Arc<OtlpIngestService>>>,
    mqtt_broker: watch::Sender<Option<Arc<ingest::MqttBroker>>>,
    background: Arc<Mutex<BackgroundHandles>>,
    master_admins: watch::Sender<Option<MasterAdmins>>,
    self_monitoring_db: watch::Sender<Option<crate::own_telemetry::SelfMonitoringDbSource>>,
}

impl Default for Routes {
    fn default() -> Self {
        Self {
            mounted: watch::Sender::new(None),
            otlp_service: watch::Sender::new(None),
            mqtt_broker: watch::Sender::new(None),
            background: Arc::new(Mutex::new(BackgroundHandles::default())),
            master_admins: watch::Sender::new(None),
            self_monitoring_db: watch::Sender::new(None),
        }
    }
}

/// Who may read `/api/runtime-info`: the master admins the resolver signs in, whether one still
/// is read again on `pool`, as the Admin Dashboard's health API asks.
#[derive(Clone)]
pub struct MasterAdmins {
    resolver: Arc<dyn AuthResolver>,
    pool: sqlx::PgPool,
}

impl std::fmt::Debug for MasterAdmins {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MasterAdmins").finish_non_exhaustive()
    }
}

impl MasterAdmins {
    /// Master admins as `resolver` signs them in, read again on `pool`.
    pub fn new(resolver: Arc<dyn AuthResolver>, pool: sqlx::PgPool) -> Self {
        Self { resolver, pool }
    }
}

impl Routes {
    /// The boot step that mounts `composition`'s feature sets here.
    pub fn step(&self, mut composition: Composition) -> BootStep {
        composition.started.background = Arc::clone(&self.background);
        let routes = self.clone();
        let composition = Arc::new(composition);
        BootStep::new("the token signing key and the routes", move || {
            let routes = routes.clone();
            let composition = Arc::clone(&composition);
            async move {
                let mounted = composition.mount().await;
                // Who may read the runtime info, as soon as the boot made the resolver that
                // signs them in: a boot that fails after it still tells a master admin what it
                // mounted.
                if let Some(resolver) = composition.started.auth.get() {
                    let resolver: Arc<dyn AuthResolver> = resolver.clone();
                    routes.answer_master_admins(MasterAdmins::new(
                        resolver,
                        composition.datastores.postgres.clone(),
                    ));
                }
                let (router, mounts) = mounted?;
                mounts.log();
                let missing = mounts
                    .not_mounted
                    .iter()
                    .filter(|entry| !entry.is_optional)
                    .count();
                let report = if missing == 0 {
                    format!("{} routers mounted", mounts.mounted.len())
                } else {
                    format!(
                        "{} routers mounted, {missing} not yet",
                        mounts.mounted.len()
                    )
                };
                let taken = composition
                    .otlp_service()
                    .filter(|_| composition.takes_telemetry());
                routes.otlp_service.send_replace(taken);
                routes.mqtt_broker.send_replace(composition.mqtt_broker());
                routes.self_monitoring_db.send_replace(Some(
                    crate::own_telemetry::SelfMonitoringDbSource::from_env(
                        composition.datastores.postgres.clone(),
                        &composition.env,
                        composition.config.port,
                    ),
                ));
                routes
                    .mounted
                    .send_replace(Some((router, Arc::new(mounts))));
                composition.say_it_runs();
                crate::receiving::start(
                    &composition.config,
                    &composition.env,
                    &composition.datastores,
                    &composition.gate,
                );
                Ok(report)
            }
        })
    }

    /// Awaits the background worker driver (allowing in-flight jobs to finish)
    /// and then signals and awaits OTLP WAL flushing within `budget` (`#14396`).
    /// First, that this process stops cleanly is written down before it
    /// exits (#14998), so a restart is never read as a crash. Then the MQTT
    /// connections end, while what their devices sent can still be stored.
    pub async fn drain_background_tasks(&self, budget: Duration) -> BackgroundDrainReport {
        let shutdown_budget = GracefulShutdownBudget::start(budget);
        if let Some(registry) = process_registry::running() {
            let said = budget.min(PROCESS_STOP_RECORD_BUDGET);
            if tokio::time::timeout(said, registry.record_stopped())
                .await
                .is_err()
            {
                tracing::debug!("Could not record that this process stops in time");
            }
        }
        if let Some(broker) = self.mqtt_broker() {
            let limit = shutdown_budget.tier_budget(Duration::ZERO, Some(MQTT_CLOSE_BUDGET));
            if tokio::time::timeout(limit, broker.close()).await.is_err() {
                tracing::warn!("graceful shutdown: not every MQTT connection ended in time");
            }
        }
        let report = drain_handles(&self.background, shutdown_budget.remaining()).await;
        // What the drain warned of.
        fleet_logs::send_the_last(LAST_LOG_LINES_BUDGET).await;
        report
    }

    /// The shared production [`OtlpIngestService`], once Telemetry has mounted.
    pub fn otlp_service(&self) -> Option<Arc<OtlpIngestService>> {
        self.otlp_service.borrow().clone()
    }

    /// Subscribes to the shared production [`OtlpIngestService`] as it mounts.
    pub fn subscribe_otlp_service(&self) -> watch::Receiver<Option<Arc<OtlpIngestService>>> {
        self.otlp_service.subscribe()
    }

    /// The shared production [`ingest::MqttBroker`], once Telemetry has mounted (`#14435`).
    pub fn mqtt_broker(&self) -> Option<Arc<ingest::MqttBroker>> {
        self.mqtt_broker.borrow().clone()
    }

    /// Subscribes to the PostgreSQL self-monitoring source once boot mounts (`#12833`).
    pub fn subscribe_self_monitoring_db(
        &self,
    ) -> watch::Receiver<Option<crate::own_telemetry::SelfMonitoringDbSource>> {
        self.self_monitoring_db.subscribe()
    }

    #[cfg(test)]
    pub(crate) fn set_self_monitoring_db(
        &self,
        source: crate::own_telemetry::SelfMonitoringDbSource,
    ) {
        self.self_monitoring_db.send_replace(Some(source));
    }

    /// Subscribes to the shared production [`ingest::MqttBroker`] as it mounts (`#14435`).
    pub fn subscribe_mqtt_broker(&self) -> watch::Receiver<Option<Arc<ingest::MqttBroker>>> {
        self.mqtt_broker.subscribe()
    }

    /// Lets `master_admins` read `/api/runtime-info`, which answers nobody until then (the boot
    /// does it once it made the resolver that signs them in).
    pub fn answer_master_admins(&self, master_admins: MasterAdmins) {
        self.master_admins.send_replace(Some(master_admins));
    }

    /// What was mounted, and what was not, once the boot has mounted them.
    pub fn mounts(&self) -> Option<Arc<FeatureMounts>> {
        self.mounted
            .borrow()
            .as_ref()
            .map(|(_, mounts)| Arc::clone(mounts))
    }

    /// What was mounted, once the boot has mounted them or `limit` passes.
    #[cfg(any(test, feature = "testkit"))]
    pub async fn mounted_within(&self, limit: Duration) -> Option<Arc<FeatureMounts>> {
        let mut mounted = self.mounted.subscribe();
        let _ = tokio::time::timeout(limit, mounted.wait_for(Option::is_some)).await;
        self.mounts()
    }

    /// A router that hands every request to the mounted routes; until they
    /// are mounted (the boot gate in front of it holds requests until then)
    /// it answers 503.
    pub fn router(&self) -> Router {
        let mounted = self.mounted.subscribe();
        let forward = move |mut request: Request| {
            normalize_trailing_slash(&mut request);
            let router = mounted.borrow().as_ref().map(|(router, _)| router.clone());
            async move {
                match router {
                    Some(router) => match router.oneshot(request).await {
                        Ok(response) => response,
                        Err(never) => match never {},
                    },
                    None => http::not_ready(),
                }
            }
        };
        Router::new()
            .fallback(forward.clone())
            .method_not_allowed_fallback(forward)
    }
}

/// Trims trailing slashes from incoming request URIs before Axum route matching
/// so SDKs and webhooks that send a trailing slash (e.g. Sentry SDKs posting to
/// `/sentry/api/{id}/envelope/` or Datadog `/datadog/intake/`, `#14435`) match
/// Express-style routes, by the rule the requests of the whole server go by
/// (`http::without_trailing_slashes`).
pub fn normalize_trailing_slash(request: &mut Request) {
    let path = request.uri().path();
    let new_path = http::without_trailing_slashes(path);
    if new_path.as_ref() == path {
        return;
    }
    let new_paq = match request.uri().query() {
        Some(q) => format!("{new_path}?{q}"),
        None => new_path.into_owned(),
    };
    let Ok(paq) = new_paq.parse::<PathAndQuery>() else {
        return;
    };
    let mut parts = request.uri().clone().into_parts();
    parts.path_and_query = Some(paq);
    if let Ok(new_uri) = Uri::from_parts(parts) {
        *request.uri_mut() = new_uri;
    }
}

/// A router that forwards every request to `active` once installed, or to
/// `fallback` while the server is still connecting its datastores (`#14395`).
pub fn swappable_router(fallback: Router, active: watch::Receiver<Option<Router>>) -> Router {
    let forward = move |mut request: Request| {
        normalize_trailing_slash(&mut request);
        let target = active.borrow().clone().unwrap_or_else(|| fallback.clone());
        async move {
            match target.oneshot(request).await {
                Ok(response) => response,
                Err(never) => match never {},
            }
        }
    };
    Router::new()
        .fallback(forward.clone())
        .method_not_allowed_fallback(forward)
}

/// Has the servers that go on know what this one leaves to be stored, as it stops.
async fn finish_telling(telling: Option<Telling>) {
    let Some(telling) = telling else {
        return;
    };
    let told = tokio::time::timeout(TOLD_WITHIN, telling.finish()).await;
    if told.is_err() {
        tracing::warn!(
            "graceful shutdown: the other servers were not told in time what this one leaves to be stored"
        );
    }
}

async fn drain_handles(
    background: &Mutex<BackgroundHandles>,
    budget: Duration,
) -> BackgroundDrainReport {
    let mut report = BackgroundDrainReport::default();
    let (worker_driver, otlp_shutdown, otlp_tasks, written_behind, cache_copy, valkey_copy) = {
        let mut bg = background.lock().await;
        if let Some(refresh) = bg.log_level_refresh.take() {
            refresh.abort();
        }
        (
            bg.worker_driver.take(),
            bg.otlp_shutdown.take(),
            std::mem::take(&mut bg.otlp_tasks),
            bg.written_behind.take(),
            bg.cache_copy.take(),
            bg.valkey_copy.take(),
        )
    };
    let (log_telling, checks_telling) = {
        let mut bg = background.lock().await;
        (bg.log_telling.take(), bg.checks_telling.take())
    };
    // Handing on what ClickHouse does not take comes last, and needs its time even when the rest
    // has used up its own.
    let to_hand_on = if written_behind.is_some() {
        HANDED_ON_WITHIN.min(budget / 4)
    } else {
        Duration::ZERO
    };
    let shutdown_budget = GracefulShutdownBudget::start(budget - to_hand_on);

    if let Some(mut driver) = worker_driver {
        report.workers_awaited = true;
        let has_otlp = otlp_shutdown.is_some() || !otlp_tasks.is_empty();
        let worker_budget = if has_otlp {
            let reserve = OTLP_FLUSH_RESERVE.min(shutdown_budget.remaining() / 2);
            shutdown_budget.tier_budget(reserve, None)
        } else {
            shutdown_budget.remaining()
        };
        match tokio::time::timeout(worker_budget, &mut driver).await {
            Ok(Ok(Ok(run_report))) => {
                report.workers_finished = true;
                report.workers_unfinished = run_report.unfinished;
                tracing::info!(
                    jobs_taken = run_report.jobs_taken,
                    runs_queued = run_report.runs_queued,
                    unfinished = report.workers_unfinished.len(),
                    "graceful shutdown: background worker driver drained"
                );
            }
            Ok(Ok(Err(err))) => {
                report.workers_finished = true;
                tracing::warn!(%err, "graceful shutdown: background worker driver ended with error");
            }
            Ok(Err(err)) => {
                tracing::warn!(%err, "graceful shutdown: background worker driver task failed");
            }
            Err(_) => {
                tracing::warn!(
                    budget_ms = u64::try_from(worker_budget.as_millis()).unwrap_or(u64::MAX),
                    "graceful shutdown: background worker driver exceeded drain budget; aborting"
                );
                driver.abort();
                let _ = driver.await;
            }
        }
    }

    // The pages on their way, those of the last requests and jobs too.
    let has_otlp = otlp_shutdown.is_some() || !otlp_tasks.is_empty();
    let reserve = if has_otlp {
        OTLP_FLUSH_RESERVE.min(shutdown_budget.remaining() / 2)
    } else {
        Duration::ZERO
    };
    let pages = tokio::time::timeout(
        shutdown_budget.tier_budget(reserve, None),
        ou_domain_incidents::on_their_way::finish(),
    );
    if pages.await.is_err() {
        tracing::warn!(
            left = ou_domain_incidents::on_their_way::left(),
            "graceful shutdown: on-call notifications were still being sent when the time was up; the job that settles stuck notifications says which"
        );
    }

    // In-flight Ask AI and investigation-thread turns: wait within the remaining grace period,
    // then interrupt and mark any still-running turns as Stale/Error so conversations unlock
    // immediately instead of spinning for 12 minutes until the stale-run sweeper notices.
    let turns = ou_ai::ask_ai::drain_active_turns(shutdown_budget.tier_budget(reserve, None)).await;
    if turns.interrupted > 0 {
        tracing::warn!(
            finished = turns.finished,
            interrupted = turns.interrupted,
            "graceful shutdown: interrupted in-flight Ask AI turns that exceeded drain budget"
        );
    } else if turns.awaited > 0 {
        tracing::info!(
            finished = turns.finished,
            "graceful shutdown: in-flight Ask AI turns drained"
        );
    }

    if has_otlp {
        report.otlp_awaited = true;
        if let Some(tx) = otlp_shutdown {
            let _ = tx.send(true);
        }
        let mut all_finished = true;
        for mut task in otlp_tasks {
            let remaining = shutdown_budget.remaining();
            match tokio::time::timeout(remaining, &mut task).await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    all_finished = false;
                    tracing::warn!(%err, "graceful shutdown: OTLP background task failed");
                }
                Err(_) => {
                    all_finished = false;
                    tracing::warn!(
                        "graceful shutdown: OTLP background task did not finish flushing within budget; aborting"
                    );
                    task.abort();
                    let _ = task.await;
                }
            }
        }
        report.otlp_finished = all_finished;
        if all_finished {
            tracing::info!("graceful shutdown: OTLP telemetry WAL flusher and shedder stopped");
        }
    }
    finish_telling(log_telling).await;

    // The telemetry lost since the last write (`TelemetryIngestLoss.flush`).
    if let Some(ledger) = ou_monitor::ingest_loss::installed() {
        let remaining = shutdown_budget.remaining();
        if tokio::time::timeout(remaining, ledger.flush())
            .await
            .is_err()
        {
            tracing::warn!("graceful shutdown: the telemetry lost was not recorded within budget");
        }
    }

    // The refusals of known keys counted since the last write
    // (`TelemetryIngestRefusalRecorder.flushAll`).
    if let Some(recorder) = ou_telemetry::key_refusals::installed() {
        let remaining = shutdown_budget.remaining();
        if tokio::time::timeout(remaining, recorder.flush_all())
            .await
            .is_err()
        {
            tracing::warn!(
                "graceful shutdown: the counts of refused telemetry were not written within budget"
            );
        }
    }

    // What the drop filters discarded since the last write (`flushDroppedCounts`).
    if let Some(recorder) = ou_telemetry::drop_filter_drops::installed() {
        let remaining = shutdown_budget.remaining();
        if tokio::time::timeout(remaining, recorder.flush_all())
            .await
            .is_err()
        {
            tracing::warn!(
                "graceful shutdown: the drop filters' counts of what they dropped were not written within budget"
            );
        }
    }

    // Nothing is sent any more: what this server counted of it is complete.
    if let Some(copy) = cache_copy {
        copy.write_the_last().await;
    }
    if let Some(copy) = valkey_copy {
        copy.write_the_last().await;
    }

    // Every SMPP session kept bound unbinds from its SMSC (`SmppConnectionPool.closeAll`, at
    // `ShutdownPriority.DataStores`): one dropped without an unbind leaves its SMSC holding the
    // bind until it times out, and some take no new one from the account meanwhile.
    let remaining = shutdown_budget.remaining();
    if tokio::time::timeout(remaining, ou_notifications::smpp_session::close_all())
        .await
        .is_err()
    {
        tracing::warn!("graceful shutdown: the SMPP sessions did not unbind within budget");
    }

    // The monitors' last logs and metrics (`MonitorLogUtil`, `MonitorMetricBuffer`), and the
    // incidents'. Last, since with ClickHouse away this takes all the time that is left.
    if let Some(behind) = written_behind {
        behind.finish(shutdown_budget.remaining(), to_hand_on).await;
    }
    finish_telling(checks_telling).await;

    report
}

/// A router a feature set mounted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mounted {
    /// Its feature set, or `None` for what Node mounts for every role.
    pub feature_set: Option<FeatureSet>,
    /// The router, and the paths it serves.
    pub router: &'static str,
}

/// A router a feature set cannot mount yet, and the store it lacks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotMounted {
    /// Its feature set, or `None` for what Node mounts for every role.
    pub feature_set: Option<FeatureSet>,
    /// The router, and the paths Node serves it at.
    pub router: &'static str,
    /// What it needs before it can be mounted: the store it lacks.
    pub lacks: &'static str,
    /// Whether the absence is expected for this edition or configuration (for example,
    /// AI credit billing on a self-hosted Community install where credits are not sold, `#21812`).
    pub is_optional: bool,
}

/// What a mounted router's state was built with: each of the parts it
/// shares with the rest of the server (a cache, an emitter, a callback), by
/// name, and whether it holds the server's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wired {
    /// The router, as [`Mounted::router`] names it.
    pub router: &'static str,
    /// Each part, and whether the state holds the server's own.
    pub parts: WiredParts,
}

/// The parts a router's state was built with, and whether each is the server's own (see
/// [`Wired`]).
pub type WiredParts = Vec<(&'static str, bool)>;

impl Wired {
    /// Whether the state holds the server's own `part`; `None` when it
    /// names no such part.
    pub fn has(&self, part: &str) -> Option<bool> {
        self.parts
            .iter()
            .find(|(name, _)| *name == part)
            .map(|(_, held)| *held)
    }
}

/// What a role mounted, and what it could not.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FeatureMounts {
    /// The routers mounted, in Node's order.
    pub mounted: Vec<Mounted>,
    /// The routers not mounted, with the stores they lack.
    pub not_mounted: Vec<NotMounted>,
    /// What else `/api/runtime-info` says: the background jobs' queues, and
    /// the jobs they cannot run yet.
    pub runtime_info: serde_json::Map<String, Value>,
    /// What the states of some mounted routers were built with, which the
    /// start-up log says.
    pub wiring: Vec<Wired>,
}

/// What the log says of a router a feature set cannot mount yet.
const NOT_MOUNTED: &str = "not mounted: it lacks a real store";

fn feature_set_name(feature_set: Option<FeatureSet>) -> &'static str {
    feature_set.map_or("every role", FeatureSet::as_str)
}

impl FeatureMounts {
    /// Says in the log what was mounted, and what was not and why.
    pub fn log(&self) {
        for mounted in &self.mounted {
            let (feature_set, router) = (feature_set_name(mounted.feature_set), mounted.router);
            tracing::info!(feature_set, router, "mounted");
        }
        for not_mounted in &self.not_mounted {
            let feature_set = feature_set_name(not_mounted.feature_set);
            let (router, lacks) = (not_mounted.router, not_mounted.lacks);
            if not_mounted.is_optional {
                tracing::debug!(feature_set, router, lacks, "AI credits are not sold here");
            } else {
                tracing::warn!(feature_set, router, lacks, "{}", NOT_MOUNTED);
            }
        }
        for wired in &self.wiring {
            let parts = wired
                .parts
                .iter()
                .map(|(name, held)| format!("{name}={held}"))
                .collect::<Vec<_>>()
                .join(" ");
            tracing::info!(router = wired.router, parts, "wired");
        }
    }

    /// The same, for `/api/runtime-info`.
    pub fn to_json(&self) -> Value {
        let mut body = self.runtime_info.clone();
        body.insert(
            "mounted".to_string(),
            json!(self
                .mounted
                .iter()
                .map(|m| json!({
                    "featureSet": feature_set_name(m.feature_set),
                    "router": m.router,
                }))
                .collect::<Vec<_>>()),
        );
        body.insert(
            "notMounted".to_string(),
            json!(self
                .not_mounted
                .iter()
                .map(|n| json!({
                    "featureSet": feature_set_name(n.feature_set),
                    "router": n.router,
                    "lacks": n.lacks,
                }))
                .collect::<Vec<_>>()),
        );
        Value::Object(body)
    }
}

/// The routers mounted so far, and the report.
#[derive(Debug, Default)]
pub struct Builder {
    routes: Router,
    frontend: Option<Arc<FrontendHost>>,
    report: FeatureMounts,
    /// The app's router once every router is mounted, for what calls the app's own routes.
    app: RouterApiClient,
    /// What every role shares ([`Builder::shared`]).
    shared: Option<Arc<SharedWiring>>,
    /// The identity routes' state, once the Identity feature set made it: the Enterprise
    /// module's sign-ins (Sign in from Vercel) sign people in with it.
    identity: Option<Arc<ou_auth::router::IdentityAppState>>,
}

impl Builder {
    /// What every role shares: what the composition made before its background jobs started, or,
    /// for a [`Context`] its caller made itself, made as the first feature set asks for it.
    fn shared(&mut self, context: &Context<'_>) -> Arc<SharedWiring> {
        if let Some(shared) = &self.shared {
            return Arc::clone(shared);
        }
        let shared = Arc::new(SharedWiring::build(WiringParts::of(context)));
        self.share(Arc::clone(&shared));
        shared
    }

    /// Serves what `shared` holds, and says in the report what it was made of.
    fn share(&mut self, shared: Arc<SharedWiring>) {
        self.wired(SHARED_WIRING, shared.report.clone());
        self.shared = Some(shared);
    }

    /// The identity routes' state, once the Identity feature set made it.
    pub fn identity_state(&self) -> Option<Arc<ou_auth::router::IdentityAppState>> {
        self.identity.clone()
    }

    /// Mounts `router` for `feature_set`.
    pub fn mount(&mut self, feature_set: Option<FeatureSet>, name: &'static str, router: Router) {
        self.routes = std::mem::take(&mut self.routes).merge(router);
        self.report.mounted.push(Mounted {
            feature_set,
            router: name,
        });
    }

    /// Mounts what `built` holds for `feature_set` as `router`; when it
    /// could not be built, logs why and notes that `router` lacks `lacks`.
    pub fn mount_built<E: std::fmt::Display>(
        &mut self,
        feature_set: Option<FeatureSet>,
        router: &'static str,
        built: Result<Router, E>,
        lacks: &'static str,
    ) {
        match built {
            Ok(built) => self.mount(feature_set, router, built),
            Err(error) => {
                tracing::error!(%error, router, "a router cannot be built");
                self.lacks(feature_set, router, lacks);
            }
        }
    }

    /// Adds `info`'s fields to what `/api/runtime-info` says: an object's
    /// fields, and nothing for anything else.
    pub fn runtime_info(&mut self, info: Value) {
        let fields = serde_json::from_value::<serde_json::Map<String, Value>>(info);
        self.report.runtime_info.extend(fields.unwrap_or_default());
    }

    /// Notes what the state of `router` was built with ([`Wired`]).
    pub fn wired(&mut self, router: &'static str, parts: WiredParts) {
        self.report.wiring.push(Wired { router, parts });
    }

    /// Notes that `router` is not mounted: it lacks `lacks`.
    pub fn lacks(
        &mut self,
        feature_set: Option<FeatureSet>,
        router: &'static str,
        lacks: &'static str,
    ) {
        self.report.not_mounted.push(NotMounted {
            feature_set,
            router,
            lacks,
            is_optional: false,
        });
    }

    /// Notes that `router` is intentionally not sold or enabled in this edition/configuration
    /// (logged at debug level and omitted from the startup "not yet" count, `#21812`).
    pub fn not_sold(
        &mut self,
        feature_set: Option<FeatureSet>,
        router: &'static str,
        lacks: &'static str,
    ) {
        self.report.not_mounted.push(NotMounted {
            feature_set,
            router,
            lacks,
            is_optional: true,
        });
    }

    /// The routers, the frontends behind them and the 404 behind those. The server hands
    /// each request on to them unrouted ([`Routes::router`]), so the route each matched is
    /// noted here for the HTTP metrics (`http.route`), as Express's `req.route` named it.
    fn finish(self) -> (Router, FeatureMounts) {
        let frontend = self.frontend;
        let fallback = move |request: Request| {
            let frontend = frontend.clone();
            ou_runtime::note_that_no_route_took(&request);
            async move { answer_unrouted(frontend.as_deref(), request).await }
        };
        let router = self
            .routes
            .fallback(fallback.clone())
            .method_not_allowed_fallback(fallback)
            .layer(axum::middleware::from_fn(
                ou_runtime::http_metrics_middleware,
            ));
        (router, self.report)
    }
}

/// What no router takes: a frontend's, or Node's 404.
async fn answer_unrouted(frontend: Option<&FrontendHost>, request: Request) -> Response {
    let (parts, _) = request.into_parts();
    if let Some(frontend) = frontend {
        let peer = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|info| info.0.ip());
        if let Some(response) = frontend
            .answer(&parts.method, &parts.uri, &parts.headers, peer)
            .await
        {
            return response;
        }
    }
    http::not_found(&parts.uri)
}

/// A feature set's mounting.
pub type MountFn = fn(&Context<'_>, &mut Builder);

/// The feature sets, in Node's order, each with its mounting.
pub const FEATURE_SETS: &[(FeatureSet, MountFn)] = &[
    (FeatureSet::Identity, identity),
    (FeatureSet::Notification, notification),
    (FeatureSet::BaseApi, base_api),
    (FeatureSet::Mcp, mcp),
    (FeatureSet::Frontend, frontend),
    (FeatureSet::Docs, docs),
    (FeatureSet::Install, install),
    (FeatureSet::ApiReference, api_reference),
    (FeatureSet::Workers, workers),
    (FeatureSet::Telemetry, telemetry),
    (FeatureSet::Workflow, workflow),
    (FeatureSet::Runbook, runbook),
];

/// The raised log levels of a process with `config` on `env`: it is the kinds of service
/// its role is (`raisedLogLevelServicesOf`), applied to its own logs, at `LOG_LEVEL` when
/// none holds.
pub fn log_level_controller(config: &AppConfig, env: &EnvSource) -> DynamicLogLevelController {
    let mut warnings = Vec::new();
    let runs_queue_workers = config.enabled_features.contains(&FeatureSet::Workers)
        && !env.parse_switch("DISABLE_QUEUE_WORKERS", false, false, &mut warnings);
    let base_log_level = env
        .get_non_empty("LOG_LEVEL")
        .unwrap_or_else(|| "INFO".to_string());
    DynamicLogLevelController::new(
        base_log_level,
        services_of(config.role.as_str(), runs_queue_workers),
        RaisedLogsOf::ThisProcess,
    )
}

/// Mounts what Node mounts for every role, then each feature set the role
/// enables, in Node's order, then the Enterprise module's routers.
pub fn mount(context: &Context<'_>) -> (Router, FeatureMounts) {
    mount_with(context, None)
}

/// [`mount`], with what the composition already made of what every role shares.
fn mount_with(context: &Context<'_>, shared: Option<Arc<SharedWiring>>) -> (Router, FeatureMounts) {
    // Whether a resource's or a project's telemetry retention overrides count, asked each time a
    // row's retention is worked out (`applyRetentionOverrideEdition`): the server's features, by
    // its license, for the whole process.
    ou_telemetry::retention_edition::install(Some(crate::licensing::server_features(
        context.edition.is_enterprise(),
        crate::billing_enabled(context.env),
        context.database.licensing(),
    )));
    let mut builder = Builder::default();
    if let Some(shared) = shared {
        builder.share(shared);
    }
    every_role(context, &mut builder);
    for (feature_set, mount) in FEATURE_SETS {
        if context.config.enabled_features.contains(feature_set) {
            mount(context, &mut builder);
        }
    }
    crate::enterprise::mount(context, &mut builder);
    let app = builder.app.clone();
    let (router, report) = builder.finish();
    let resolver: Arc<dyn AuthResolver> = context.auth.clone();
    let router = router.layer(axum::middleware::from_fn_with_state(
        resolver,
        attach_permission_hash_headers,
    ));
    // What calls the app's own routes calls this router. It holds the router that holds it,
    // which lives as long as the process does.
    app.serve(router.clone());
    (router, report)
}

/// `/api/runtime-info`: the role, its feature sets, and what they mounted
/// (empty lists, and `mounted: false`, until the boot has mounted them).
///
/// Answered to master admins only, with the check the Admin Dashboard's health
/// API makes (a master admin's session or the Master API key), as Node told
/// this only in that answer; until the boot made the resolver that signs them
/// in, it answers that the app is starting.
pub fn runtime_info(routes: Routes, config: &AppConfig) -> Router {
    let role = config.role.as_str();
    let features: Vec<&'static str> = config.enabled_features.iter().map(|f| f.as_str()).collect();
    Router::new().route(
        "/api/runtime-info",
        get(move |headers: HeaderMap| {
            let master_admins = routes.master_admins.borrow().clone();
            let mounts = routes.mounts();
            let features = features.clone();
            async move {
                let Some(master_admins) = master_admins else {
                    return http::not_ready();
                };
                if let Err(refusal) = ou_admin::master_admin_auth::master_admin_of(
                    master_admins.resolver.as_ref(),
                    Some(&master_admins.pool),
                    &headers,
                    true,
                )
                .await
                {
                    return refusal;
                }
                let mut body = mounts.as_deref().cloned().unwrap_or_default().to_json();
                body["routesMounted"] = json!(mounts.is_some());
                body["role"] = json!(role);
                body["features"] = json!(features);
                Json(body).into_response()
            }
        }),
    )
}

/// The app's version, as Node's `AppVersion` reads it.
pub(super) fn app_version(env: &EnvSource) -> String {
    env.app_version()
}

/// What `packages/App/Index.ts` and `StartServer` mount whatever the role.
fn every_role(context: &Context<'_>, builder: &mut Builder) {
    builder.mount(
        None,
        "ou_app::assets::VendorAssets (/oneuptime-assets: fonts, highlighter, Tailwind, brand images, mermaid)",
        VendorAssets::new(context.files.common()).into_router(),
    );
    builder.mount(
        None,
        QUEUE_SIZE_ROUTER,
        queue_size_route("/metrics/queue-size", queue_backlog(context)),
    );
    admin(context, builder);
    match context.realtime {
        Some(socket) => builder.mount(None, REALTIME_ROUTER, socket.clone()),
        None => builder.lacks(
            None,
            REALTIME_ROUTER,
            "a started RealtimeServer (started automatically by Composition::mount)",
        ),
    }
}

/// The root queue size's name in the report.
const QUEUE_SIZE_ROUTER: &str = "ou_workers::build_metrics_router (/metrics/queue-size: the backlog of the queues this process takes jobs from, WORKER_QUEUES or its role's, as Node's AppMetricsAPI counts it for KEDA) on the PostgreSQL job queue";

/// The backlog of the queues this process takes jobs from: the background
/// jobs' own count where they run, and else the same count read from the
/// queue. Both leave out the queues that insert into ClickHouse while
/// ClickHouse pushes back, which a key in Valkey says, as Node's
/// `AppQueueService.getQueueBacklogSize` does.
pub(super) fn queue_backlog(context: &Context<'_>) -> Arc<dyn QueueBacklogProvider> {
    match context.workers {
        Some(runtime) => Arc::clone(runtime) as Arc<dyn QueueBacklogProvider>,
        None => Arc::new(WorkerQueueBacklog::new(
            Arc::new(PgQueueBackend::new(context.datastores.postgres.clone())),
            WorkerConfig::from_env(context.env).worker_queues.queues,
            Some(context.datastores.cache_backend()),
        )),
    }
}

/// `path`, answering GET with `provider`'s backlog as
/// `ou_workers::build_metrics_router` answers it. Any other method is left
/// to the routes behind it, as Express's `router.get` leaves it.
pub(super) fn queue_size_route(
    path: &'static str,
    provider: Arc<dyn QueueBacklogProvider>,
) -> Router {
    Router::new().route(path, get_service(build_metrics_router(provider)))
}

mod ai_and_analytics;
mod core_and_notifications;
mod runbook_and_jobs;
mod runbook_step_context;
mod shared_wiring;
#[cfg(test)]
#[path = "features_tests.rs"]
mod tests;

pub use ai_and_analytics::external_mcp_access;
pub(crate) use ai_and_analytics::{
    ai_clickhouse_query_client, code_hosts_block_private_addresses, github_app, read_only_ai_tools,
};
pub(crate) use core_and_notifications::project_send_checks;
pub use core_and_notifications::{read_docs_nav, DOCS_NAV_FILE};
pub(crate) use runbook_and_jobs::{runbook_step_executor, runbook_store};
pub(crate) use shared_wiring::{SharedWiring, WiringParts};

use ai_and_analytics::mcp;
use core_and_notifications::{
    admin, api_reference, base_api, docs, frontend, identity, install, notification, telemetry,
    workers, workflow, REALTIME_ROUTER,
};
use runbook_and_jobs::runbook;
use shared_wiring::SHARED_WIRING;
