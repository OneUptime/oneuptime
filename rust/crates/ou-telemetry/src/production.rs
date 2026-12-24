//! Production OTLP HTTP router & gRPC server builder (`production.rs`).
//!
//! Assembles the PostgreSQL + server's cache + ClickHouse + local-disk WAL OTLP ingestion
//! stack ready for `ou-app` / `bins/oneuptime`:
//! - [`PgBillingProjectAdmission`] + [`ProjectAdmission`] + [`PgIngestionKeys`]
//! - [`ValkeyRpmLimiter`] (or [`InMemoryRpmLimiter`] in single-node deployments without Valkey)
//! - [`ValkeyQueueShedder`] reading Valkey's memory and the telemetry buffer on disk
//! - [`PgValkeyBudgetGate`] reading `GlobalConfig`/`Project`/`TelemetryIngestionKey`
//!   and accounting atomically in Valkey
//! - [`PgScrubRuleStore`] + [`PgPipelineConfigProvider`] + [`TelemetryServiceResolver`]
//!   (using Valkey cache when configured, or [`LocalCacheBackend`] in single-node mode)
//! - [`WalBatchWriter`] wired with [`TelemetryInsertBackpressure`] so ClickHouse
//!   insert failures/backpressure mark [`crate::TELEMETRY_INSERT_BACKPRESSURE_KEY`]

use crate::auth::{
    InMemoryRpmLimiter, IngestionBudgetGate, KeyLookup, QueueShedder, RpmRateLimiter,
    TelemetryIngestionSwitch,
};
use crate::billing_admission::PgBillingProjectAdmission;
use crate::budget_gate::PgValkeyBudgetGate;
use crate::decompress::{MAX_DECOMPRESSED_OTLP_BODY_BYTES, MAX_OTLP_REQUEST_BYTES};
use crate::ingestion_keys::{KeySecrets, PgIngestionKeys};
use crate::inventory::openstack::store::OPENSTACK_INVENTORY_STALE_MINUTES_ENV;
use crate::inventory::settings::{self as inventory_settings, InventorySettings};
use crate::inventory::snapshot_throttle::{
    self, throttle_ms_from_setting, DEFAULT_INGEST_SNAPSHOT_THROTTLE_MS,
    INGEST_SNAPSHOT_THROTTLE_ENV,
};
use crate::otlp_grpc::{
    spawn_otlp_grpc_server_with_streams, OtlpGrpcServerHandle, DEFAULT_GRPC_MAX_CONCURRENT_STREAMS,
};
use crate::otlp_http::{
    build_otlp_http_router, set_log_exception_extraction_enabled, OtlpIngestService,
    PipelineConfigProvider,
};
use crate::pipeline_config::PgPipelineConfigProvider;
use crate::pipelines::ScrubRuleStore;
use crate::scrub_rules::PgScrubRuleStore;
use crate::service_resolution::{PgTelemetryServiceStore, TelemetryServiceResolver};
use crate::telemetry_config::TelemetryConfigVersions;
use crate::ttl_cache::{CacheClock, SystemClock};
use crate::valkey_gates::{
    QueueShedderSettings, TelemetryInsertBackpressure, ValkeyQueueShedder, ValkeyRpmLimiter,
};
use crate::wal_writer::{WalBatchWriter, WalBatcherConfig, WalWriterError};
use axum::Router;
use ou_admin::telemetry_refusals::TelemetryIngestRefusalsFleet;
use ou_billing::{BillingService, SubscriptionPlans};
use ou_cache::{CacheBackend, LocalCacheBackend, PubSubBackend, ServerCache};
use ou_config::EnvSource;
use ou_db_ch::ClickHouseClient;
use ou_model_hooks::DashboardUrl;
use sqlx::PgPool;
use std::fmt;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// Dependencies and configuration for [`build_production_otlp_router`].
pub struct ProductionOtlpConfig {
    /// PostgreSQL connection pool.
    pub pool: PgPool,
    /// The server's cache: Valkey, or its own process where none is set up.
    pub cache: Arc<dyn ServerCache>,
    /// When the projects' scrub rules, drop filters, pipelines and prices last changed, as this
    /// process's own writes of them are announced to; one on `cache` where none is given.
    pub config_versions: Option<Arc<TelemetryConfigVersions>>,
    /// Local-disk WAL batcher settings.
    pub wal_config: WalBatcherConfig,
    /// Key secrets (`ENCRYPTION_SECRET` and optional `ENCRYPTION_SECRET_PREVIOUS`).
    pub key_secrets: KeySecrets,
    /// Installation encryption secret for keyed exception fingerprints & scrub hash tokens.
    pub encryption_secret: String,
    /// Whether `BILLING_ENABLED=true`.
    pub billing_enabled: bool,
    /// Configured subscription plans (`SUBSCRIPTION_PLAN_*`).
    pub subscription_plans: SubscriptionPlans,
    /// Optional Enterprise billing service for live Free-plan payment-method checks.
    pub billing_service: Option<Arc<BillingService>>,
    /// Global kill switch (`DISABLE_TELEMETRY_INGESTION`).
    pub ingestion_disabled: bool,
    /// Queue shedder thresholds (`TELEMETRY_INGEST_*`).
    pub shedder_settings: QueueShedderSettings,
    /// Wire body ceiling (defaults to [`MAX_OTLP_REQUEST_BYTES`]).
    pub max_wire_bytes: usize,
    /// Decompressed body ceiling (defaults to [`MAX_DECOMPRESSED_OTLP_BODY_BYTES`]).
    pub max_decompressed_bytes: usize,
    /// Per-pod ceiling on concurrent in-flight decoded telemetry bytes
    /// (`TELEMETRY_DECODE_MAX_INFLIGHT_BYTES`, default 256 MiB).
    pub decode_max_inflight_bytes: usize,
    /// Whether error logs extract exception rows (`TELEMETRY_LOG_EXCEPTION_EXTRACTION_ENABLED`).
    pub log_exception_extraction_enabled: bool,
    /// How long the inventories' metric mirrors leave a row whose identity did not
    /// change unwritten, in milliseconds (`INGEST_SNAPSHOT_THROTTLE_MS`; `0` is off).
    pub snapshot_throttle_ms: u64,
    /// After how many minutes unseen the clean-up takes a part of an OpenStack cloud away, as
    /// `OPENSTACK_INVENTORY_STALE_MINUTES` says: one that has not changed is written that much
    /// more often.
    pub openstack_stale_minutes: Option<String>,
    /// What the inventory writers and discovery read: `VMWARE_INVENTORY_STALE_MINUTES`,
    /// `PVE_NATIVE_NODE_SILENCE_DETECTION`, `PVE_SILENT_NODE_RETENTION_HOURS` and
    /// `CLOUD_RESOURCE_AUTO_CREATE_BUDGET`.
    pub inventory_settings: InventorySettings,
    /// Where the dashboard is, for the links of the lines an ingest writes in a record's
    /// feed, a new resource's among them (`HTTP_PROTOCOL`, `HOST`).
    pub dashboard_url: DashboardUrl,
    /// The databases discovery may create for a project
    /// (`DATABASE_SERVER_AUTO_CREATE_BUDGET`, default 500).
    pub database_server_auto_create_budget: u64,
}

impl fmt::Debug for ProductionOtlpConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProductionOtlpConfig")
            .field("cache", &self.cache)
            .field("billing_enabled", &self.billing_enabled)
            .field("ingestion_disabled", &self.ingestion_disabled)
            .field("shedder_settings", &self.shedder_settings)
            .field("max_wire_bytes", &self.max_wire_bytes)
            .field("max_decompressed_bytes", &self.max_decompressed_bytes)
            .finish_non_exhaustive()
    }
}

impl ProductionOtlpConfig {
    /// Creates a `ProductionOtlpConfig` with standard production body ceilings and shedder defaults.
    pub fn new(
        pool: PgPool,
        cache: Arc<dyn ServerCache>,
        wal_config: WalBatcherConfig,
        encryption_secret: impl Into<String>,
        previous_encryption_secret: Option<String>,
    ) -> Self {
        let encryption_secret = encryption_secret.into();
        let key_secrets = KeySecrets::new(encryption_secret.clone(), previous_encryption_secret);
        Self {
            pool,
            cache,
            config_versions: None,
            wal_config,
            key_secrets,
            encryption_secret,
            billing_enabled: false,
            subscription_plans: SubscriptionPlans::default(),
            billing_service: None,
            ingestion_disabled: false,
            shedder_settings: QueueShedderSettings::default(),
            max_wire_bytes: MAX_OTLP_REQUEST_BYTES,
            max_decompressed_bytes: MAX_DECOMPRESSED_OTLP_BODY_BYTES,
            decode_max_inflight_bytes:
                crate::decode_budget::DEFAULT_TELEMETRY_DECODE_MAX_INFLIGHT_BYTES,
            log_exception_extraction_enabled: true,
            snapshot_throttle_ms: DEFAULT_INGEST_SNAPSHOT_THROTTLE_MS,
            openstack_stale_minutes: None,
            inventory_settings: InventorySettings::default(),
            dashboard_url: DashboardUrl::default(),
            database_server_auto_create_budget:
                crate::auto_create_budget::DEFAULT_DATABASE_SERVER_AUTO_CREATE_BUDGET,
        }
    }

    /// Applies registered telemetry environment settings from `env`
    /// (`TELEMETRY_FANIN_*`, `TELEMETRY_WAL_DIR`, `TELEMETRY_LOG_EXCEPTION_EXTRACTION_ENABLED`,
    /// `INGEST_SNAPSHOT_THROTTLE_MS`, the inventories' [`InventorySettings`]), and where the
    /// dashboard is.
    pub fn apply_env(&mut self, env: &EnvSource) {
        self.dashboard_url = DashboardUrl::from_env(env);
        self.snapshot_throttle_ms = throttle_ms_from_setting(env.get(INGEST_SNAPSHOT_THROTTLE_ENV));
        self.openstack_stale_minutes = env
            .get(OPENSTACK_INVENTORY_STALE_MINUTES_ENV)
            .map(str::to_string);
        self.inventory_settings = InventorySettings::from_env(env);
        let dir = env
            .get_non_empty("TELEMETRY_WAL_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| self.wal_config.wal.dir.clone());
        self.wal_config = WalBatcherConfig::from_env(dir, env);
        let mut warnings = Vec::new();
        self.log_exception_extraction_enabled = env.parse_bool(
            "TELEMETRY_LOG_EXCEPTION_EXTRACTION_ENABLED",
            true,
            false,
            &mut warnings,
        );
        self.database_server_auto_create_budget =
            crate::auto_create_budget::database_server_auto_create_budget(env, &mut warnings);
        self.decode_max_inflight_bytes =
            crate::decode_budget::telemetry_decode_max_inflight_bytes(env, &mut warnings);
        for warning in &warnings {
            tracing::warn!(key = %warning.key, "{}", warning.message);
        }
    }
}

/// Complete production OTLP HTTP/gRPC runtime returned by [`build_production_otlp_router`].
pub struct ProductionOtlpRuntime {
    /// Mounted Axum router (`/otlp/v1/*` and `/telemetry/otlp/v1/*`).
    pub router: Router,
    /// Shared [`OtlpIngestService`] consumed by both HTTP and gRPC servers.
    pub service: Arc<OtlpIngestService>,
    /// PostgreSQL ingestion keys store.
    pub ingestion_keys: Arc<PgIngestionKeys>,
    /// PostgreSQL + Valkey PAYG billing admission gate.
    pub billing_admission: Arc<PgBillingProjectAdmission>,
    /// PostgreSQL + Valkey 3-tier ingestion budget gate.
    pub budget_gate: Arc<PgValkeyBudgetGate>,
    /// The shedder, which reads Valkey's memory and the telemetry buffer on disk.
    pub shedder: Arc<ValkeyQueueShedder>,
    /// The marker that ClickHouse pushes back on inserts, in the server's cache.
    pub backpressure: Arc<TelemetryInsertBackpressure>,
}

impl fmt::Debug for ProductionOtlpRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProductionOtlpRuntime")
            .field("service", &self.service)
            .field("shedder", &self.shedder)
            .field("backpressure", &self.backpressure)
            .finish_non_exhaustive()
    }
}

impl ProductionOtlpRuntime {
    /// Starts the background WAL-to-ClickHouse flusher and queue shedder refresher
    /// until `shutdown` signals `true`.
    pub fn spawn_background_tasks(
        &self,
        clickhouse: ClickHouseClient,
        shutdown: watch::Receiver<bool>,
    ) -> Vec<JoinHandle<()>> {
        let flusher = self
            .service
            .wal_writer
            .spawn_background_flusher(clickhouse, shutdown.clone());
        let refresher = self.shedder.spawn_background_refresher(shutdown);
        vec![flusher, refresher]
    }

    /// Starts the native HTTP/2 OTLP/gRPC server bound to `addr` sharing the
    /// exact same production [`OtlpIngestService`].
    pub async fn spawn_grpc_server(
        &self,
        addr: SocketAddr,
    ) -> std::io::Result<OtlpGrpcServerHandle> {
        spawn_production_otlp_grpc_server(
            addr,
            Arc::clone(&self.service),
            DEFAULT_GRPC_MAX_CONCURRENT_STREAMS,
        )
        .await
    }
}

/// Builds the full production OTLP HTTP router and shared [`OtlpIngestService`]
/// backed by PostgreSQL, Valkey, and `LocalDiskWal` + ClickHouse backpressure.
pub fn build_production_otlp_router(
    config: ProductionOtlpConfig,
) -> Result<ProductionOtlpRuntime, WalWriterError> {
    let clock: Arc<dyn CacheClock> = Arc::new(SystemClock);
    let server_cache: Arc<dyn CacheBackend> = config.cache.clone();
    let valkey = config.cache.as_valkey().cloned().map(Arc::new);
    let cache: Option<Arc<dyn CacheBackend>> = valkey.clone().map(|v| v as Arc<dyn CacheBackend>);
    let pubsub: Option<Arc<dyn PubSubBackend>> =
        valkey.clone().map(|v| v as Arc<dyn PubSubBackend>);
    let valkey_client = valkey.as_ref().map(|v| v.client().clone());

    let billing_admission = Arc::new(PgBillingProjectAdmission::new(
        config.pool.clone(),
        config.billing_enabled,
        config.subscription_plans,
        config.billing_service,
        cache.clone(),
        Arc::clone(&clock),
    ));
    let project_admission = Arc::new(Arc::clone(&billing_admission).into_project_admission());

    let ingestion_keys = Arc::new(PgIngestionKeys::new(
        config.pool.clone(),
        config.key_secrets,
        cache.clone(),
        pubsub.clone(),
        project_admission,
        Arc::clone(&clock),
    ));

    let rpm_limiter: Arc<dyn RpmRateLimiter> = match valkey_client.clone() {
        Some(client) => Arc::new(ValkeyRpmLimiter::new(client)),
        None => Arc::new(InMemoryRpmLimiter::new()),
    };

    let shedder = ValkeyQueueShedder::new(valkey_client.clone(), config.shedder_settings);
    // What it refuses, where OneUptime Health reads it (#12764).
    let refusals = TelemetryIngestRefusalsFleet::new(Arc::clone(&server_cache));
    let shedder = Arc::new(shedder.with_refusals_fleet(Arc::new(refusals)));

    let budget_gate = Arc::new(PgValkeyBudgetGate::with_clock(
        config.pool.clone(),
        valkey_client,
        Arc::clone(&clock),
    ));

    let versions = config.config_versions.unwrap_or_else(|| {
        Arc::new(TelemetryConfigVersions::new(
            cache.clone(),
            pubsub,
            Arc::clone(&clock),
        ))
    });
    let scrub_store: Arc<dyn ScrubRuleStore> = Arc::new(PgScrubRuleStore::new(
        config.pool.clone(),
        Arc::clone(&versions),
        Arc::clone(&clock),
    ));
    let pipeline_config: Arc<dyn PipelineConfigProvider> = Arc::new(PgPipelineConfigProvider::new(
        config.pool.clone(),
        versions,
        clock,
    ));

    let service_cache: Arc<dyn CacheBackend> = cache
        .clone()
        .unwrap_or_else(|| Arc::new(LocalCacheBackend::new(20_000)));
    let service_resolver = Arc::new(
        TelemetryServiceResolver::new(
            Arc::new(
                PgTelemetryServiceStore::new(config.pool)
                    .with_valkey(valkey.clone())
                    .with_dashboard_url(config.dashboard_url.clone())
                    .with_database_server_budget(config.database_server_auto_create_budget),
            ),
            service_cache,
        )
        .with_dashboard_url(config.dashboard_url),
    );

    let backpressure = Arc::new(TelemetryInsertBackpressure::new(server_cache));
    let wal_writer =
        WalBatchWriter::open(config.wal_config)?.with_backpressure(Arc::clone(&backpressure));
    let wal_writer = Arc::new(wal_writer);
    shedder.attach_wal_writer(Arc::clone(&wal_writer));
    set_log_exception_extraction_enabled(config.log_exception_extraction_enabled);
    crate::decode_budget::configure(config.decode_max_inflight_bytes);
    snapshot_throttle::configure(config.snapshot_throttle_ms, valkey);
    inventory_settings::configure(config.inventory_settings);
    crate::server_cache::configure(config.cache);
    crate::inventory::openstack::store::configure(config.openstack_stale_minutes.as_deref());

    let service = Arc::new(OtlpIngestService {
        switch: Arc::new(TelemetryIngestionSwitch::new(config.ingestion_disabled)),
        key_lookup: Arc::clone(&ingestion_keys) as Arc<dyn KeyLookup>,
        rpm_limiter,
        shedder: Arc::clone(&shedder) as Arc<dyn QueueShedder>,
        budget_gate: Arc::clone(&budget_gate) as Arc<dyn IngestionBudgetGate>,
        scrub_store,
        pipeline_config,
        wal_writer,
        encryption_secret: config.encryption_secret,
        max_wire_bytes: config.max_wire_bytes,
        max_decompressed_bytes: config.max_decompressed_bytes,
        service_resolver,
    });

    let router = build_otlp_http_router(Arc::clone(&service));

    Ok(ProductionOtlpRuntime {
        router,
        service,
        ingestion_keys,
        billing_admission,
        budget_gate,
        shedder,
        backpressure,
    })
}

/// Starts the native HTTP/2 OTLP/gRPC server bound to `addr` for a production
/// [`OtlpIngestService`], each connection taking at most
/// `max_concurrent_streams` streams at once (`GRPC_MAX_CONCURRENT_STREAMS`).
pub async fn spawn_production_otlp_grpc_server(
    addr: SocketAddr,
    service: Arc<OtlpIngestService>,
    max_concurrent_streams: u32,
) -> std::io::Result<OtlpGrpcServerHandle> {
    spawn_otlp_grpc_server_with_streams(addr, service, max_concurrent_streams).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::valkey_gates::is_clickhouse_pushing_back;
    use ou_db_ch::WalConfig;
    use std::net::{IpAddr, Ipv4Addr};
    use uuid::Uuid;

    #[tokio::test]
    async fn production_otlp_config_apply_env_build_tasks_and_grpc_lifecycle(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let wal_dir = tempfile::tempdir()?;
        let wal_dir_override = tempfile::tempdir()?;

        let mut cfg = ProductionOtlpConfig::new(
            pool.clone(),
            Arc::new(LocalCacheBackend::new(64)),
            WalBatcherConfig::new(WalConfig::new(wal_dir.path().to_path_buf())),
            "secret-current",
            Some("secret-prev".to_string()),
        );
        let debug_cfg = format!("{cfg:?}");
        assert!(debug_cfg.contains("ProductionOtlpConfig"));

        let mut env = EnvSource::new();
        env.set(
            "TELEMETRY_WAL_DIR",
            wal_dir_override.path().to_string_lossy(),
        );
        env.set("TELEMETRY_LOG_EXCEPTION_EXTRACTION_ENABLED", "false");
        env.set("INGEST_SNAPSHOT_THROTTLE_MS", "2500");
        env.set("OPENSTACK_INVENTORY_STALE_MINUTES", "45");
        env.set("TELEMETRY_DECODE_MAX_INFLIGHT_BYTES", "0");
        cfg.apply_env(&env);
        assert!(!cfg.log_exception_extraction_enabled);
        assert_eq!(cfg.snapshot_throttle_ms, 2500);
        assert_eq!(cfg.openstack_stale_minutes.as_deref(), Some("45"));

        // Build without Valkey, exercise Debug, background tasks, and gRPC server shutdown.
        let runtime = build_production_otlp_router(cfg)?;
        let debug_rt = format!("{runtime:?}");
        assert!(debug_rt.contains("ProductionOtlpRuntime"));

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let clickhouse =
            ClickHouseClient::new(ou_db_ch::ClickHouseConfig::new("http://127.0.0.1:58123"))?;
        let handles = runtime.spawn_background_tasks(clickhouse, shutdown_rx);
        assert_eq!(handles.len(), 2);
        let _ = shutdown_tx.send(true);
        for handle in handles {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(2), handle).await;
        }

        let grpc = runtime
            .spawn_grpc_server(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
            .await?;
        assert_ne!(grpc.local_addr.port(), 0);
        grpc.shutdown().await;

        // Also build with a Valkey backend when available.
        if let Ok(url) = std::env::var("OU_TEST_VALKEY_URL") {
            let valkey = Arc::new(ou_cache::ValkeyCacheBackend::connect(&url).await?);
            let wal_dir_v = tempfile::tempdir()?;
            let cfg_v = ProductionOtlpConfig::new(
                pool,
                valkey,
                WalBatcherConfig::new(WalConfig::new(wal_dir_v.path().to_path_buf())),
                "secret-current",
                None,
            );
            build_production_otlp_router(cfg_v)?;
            // The process-wide throttle is put back for the tests after this one.
            snapshot_throttle::configure(0, None);
        }
        Ok(())
    }

    /// What the ingest refuses, and that ClickHouse pushes back, is said where OneUptime Health
    /// reads it on a server without Valkey too (#17579).
    #[tokio::test]
    async fn what_goes_wrong_is_said_in_the_servers_own_cache(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let wal_dir = tempfile::tempdir()?;
        let mut wal = WalConfig::new(wal_dir.path().to_path_buf());
        wal.max_total_bytes = 1_000;
        let cache = Arc::new(LocalCacheBackend::new(64));
        let config = ProductionOtlpConfig::new(
            pool,
            cache.clone(),
            WalBatcherConfig::new(wal),
            "secret-current",
            None,
        );
        let runtime = build_production_otlp_router(config)?;

        // More than half of the buffer is one project's.
        let project = Uuid::new_v4().to_string();
        let row = format!("{{\"body\":\"{}\"}}\n", "a".repeat(600)).into_bytes();
        let rows = vec![("LogItemV3".to_string(), row, 1)];
        let buffer = &runtime.service.wal_writer;
        buffer
            .commit_request_batches_for_project(&project, rows)
            .await?;
        runtime.shedder.refresh().await;
        let processes = TelemetryIngestRefusalsFleet::new(cache.clone())
            .read_snapshots()
            .await?;
        let refused = processes
            .iter()
            .flat_map(|process| &process.write.wal_projects);
        let refused: Vec<&str> = refused.map(|refused| refused.project_id.as_str()).collect();
        assert_eq!(refused, [project]);

        assert!(!is_clickhouse_pushing_back(cache.as_ref()).await);
        assert!(runtime.backpressure.record().await);
        assert!(is_clickhouse_pushing_back(cache.as_ref()).await);
        Ok(())
    }
}
