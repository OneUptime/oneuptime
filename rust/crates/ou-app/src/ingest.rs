//! Telemetry and monitor ingestion routes (`ou_ingest` & `ou_telemetry`):
//! - Production OTLP HTTP/gRPC (`ou_telemetry::build_production_otlp_router`):
//!   `/otlp/v1/*` and `/telemetry/otlp/v1/*` backed by PostgreSQL ingestion keys,
//!   `PgBillingProjectAdmission`, `PgValkeyBudgetGate`, `ValkeyRpmLimiter`,
//!   `ValkeyQueueShedder`, `PgScrubRuleStore`, `PgPipelineConfigProvider`,
//!   `LocalDiskWal`, and ClickHouse insert backpressure (`TELEMETRY_INSERT_BACKPRESSURE_KEY`).
//! - Compatible observability protocols (`ou_ingest::compatible`): Prometheus
//!   remote write, Loki, Splunk HEC, Datadog and Sentry under `/telemetry` and
//!   the root, backed by Node's PostgreSQL ingestion keys, `PgBillingProjectAdmission`,
//!   Valkey invalidation, and ClickHouse.
//! - Secondary telemetry protocols (`ou_ingest::secondary`): Fluentd, syslog,
//!   Firehose, Pub/Sub, Vercel, Pyroscope, change and security events,
//!   OpenLineage, dbt, Kubernetes cost, product analytics, Fivetran, Airbyte,
//!   OpAMP, dSYMs, Android log sessions, and MQTT over WebSocket backed by
//!   `PgDsymStore`, `ValkeyDedupStore`, `PgAnalyticsAppStore`, and
//!   `PgSecondaryFeedStore` (keeping `/metrics/queue-size` strictly under
//!   `/telemetry` so it never collides with the App's root `/metrics/queue-size`).
//! - Source Maps (`ou_ingest::source_maps`): `/source-maps/v1/upload` and
//!   `/telemetry/source-maps/v1/upload` backed by `PgSourceMapsStore` and `ou-blob`.
//! - Session Replay (`ou_ingest::session_replay`): `/session-replay/*` and
//!   `/telemetry/session-replay/*` backed by PostgreSQL `RumApplication`
//!   policies, Valkey byte counters & kill switches, `ou-blob` large chunk
//!   offload, ClickHouse metadata inserts, and the image's `BrowserRecorder`
//!   bundle.
//! - Monitor Ingest (`ou_ingest::monitor_ingest`): `ServerMonitorIngest` and
//!   `IncomingRequestIngest` backed by PostgreSQL `Monitor` rows, optional
//!   Valkey edge cache & wrong-secret rate limiting, and `PgJobEnqueuer`.

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_billing::{BillingService, BillingSettings, SubscriptionPlans};
use ou_cache::{CacheBackend, PubSubBackend, ValkeyCacheBackend};
use ou_config::EnvSource;
use ou_db_ch::WalConfig;
use ou_ingest::auth::{BasicJwtOidcVerifier, SheddingController, TelemetryState};
use ou_ingest::compatible;
use ou_ingest::monitor_ingest::{self, MonitorIngestState};
use ou_ingest::pg_key_store::PgTelemetryKeyStore;
use ou_ingest::replay_artifacts::RecorderArtifacts;
use ou_ingest::replay_liveness::{ApplicationLiveness, RumApplicationLiveness};
use ou_ingest::replay_policy::{PgSessionReplayPolicySource, SessionReplayGate};
use ou_ingest::replay_valkey::{ReplayValkey, ValkeyReplay};
use ou_ingest::secondary;
use ou_ingest::session_replay::{
    self, SessionReplayChunkStorage, SessionReplaySettings, SessionReplayState,
};
use ou_ingest::source_maps::{self, SourceMapState};
use ou_monitor::monitor_keys::KeySecrets as MonitorKeySecrets;
use ou_security::{
    CacheRateLimitStore, ClientIpResolver, ClusterKeyAuthorization, WrongClusterKeyLimit,
};
use ou_telemetry::{
    build_production_otlp_router, CacheClock, KeySecrets, PgBillingProjectAdmission,
    PgIngestionKeys, ProductionOtlpConfig, ProductionOtlpRuntime, QueueShedderSettings,
    SystemClock, WalBatcherConfig, DEFAULT_PROJECT_QUEUE_LIMIT,
    DEFAULT_VALKEY_MEMORY_LIMIT_PERCENT,
};

use crate::database::AppDatabase;
use crate::datastores::Datastores;
use crate::edition::Edition;
use crate::enterprise::EnterpriseContext;
use crate::features::{Composition, Context};
use crate::probes::ClickHouseInserts;

/// What the compatible routes lack where they are not mounted.
pub const COMPATIBLE_LACKS: &str =
    "a Valkey (VALKEY_HOST), where every replica shares key invalidation, wrong-cluster-key limits and billing verdicts";

/// What the session replay routes lack where they are not mounted.
pub const SESSION_REPLAY_LACKS: &str =
    "a Valkey (VALKEY_HOST), where every replica shares session replay byte counters, kill switches and key changes";

/// What the OTLP routes lack where they are not mounted.
pub const OTLP_LACKS: &str =
    "a Valkey (VALKEY_HOST), where every replica shares ingestion budgets, RPM limits, queue shedding and ClickHouse backpressure";

/// What the secondary telemetry routes lack where they are not mounted.
pub const SECONDARY_LACKS: &str =
    "a Valkey (VALKEY_HOST), where every replica shares deduplication ledgers, key invalidation and wrong-cluster-key limits";

/// What the source map upload routes lack where they are not mounted.
pub const SOURCE_MAPS_LACKS: &str =
    "a Valkey (VALKEY_HOST), where every replica shares key invalidation and wrong-cluster-key limits";

fn billing_service(
    env: &EnvSource,
    edition: &Edition,
    enterprise: &EnterpriseContext<'_>,
) -> Option<Arc<BillingService>> {
    let billing_enabled = crate::billing_enabled(env);
    if !billing_enabled {
        return None;
    }
    let provider = edition
        .module()
        .and_then(|module| module.billing_provider(enterprise));
    let settings = BillingSettings::new(
        billing_enabled,
        env.get("BILLING_PRIVATE_KEY").unwrap_or_default(),
        env.get("WATCHED_TABLE_STRIPE_PRICE_ID").unwrap_or_default(),
    );
    Some(Arc::new(BillingService::new(settings, provider)))
}

fn telemetry_wal_dir(env: &EnvSource) -> PathBuf {
    env.get_non_empty("TELEMETRY_WAL_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("oneuptime-telemetry-wal"))
}

fn telemetry_ingestion_disabled(env: &EnvSource) -> bool {
    let mut warnings = Vec::new();
    let disabled = env.parse_switch("DISABLE_TELEMETRY_INGESTION", false, false, &mut warnings);
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    disabled
}

fn queue_shedder_settings(env: &EnvSource) -> QueueShedderSettings {
    let mut warnings = Vec::new();
    let project_queue_limit = u64::try_from(env.parse_int(
        "TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT",
        i64::try_from(DEFAULT_PROJECT_QUEUE_LIMIT).unwrap_or(i64::MAX),
        Some(0),
        None,
        &mut warnings,
    ))
    .unwrap_or(DEFAULT_PROJECT_QUEUE_LIMIT);
    let valkey_memory_limit_percent = u64::try_from(env.parse_int(
        "TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT",
        i64::try_from(DEFAULT_VALKEY_MEMORY_LIMIT_PERCENT).unwrap_or(85),
        Some(0),
        Some(100),
        &mut warnings,
    ))
    .unwrap_or(DEFAULT_VALKEY_MEMORY_LIMIT_PERCENT);
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    QueueShedderSettings {
        project_queue_limit,
        valkey_memory_limit_percent,
        ..QueueShedderSettings::default()
    }
}

fn build_otlp_runtime_parts(
    env: &EnvSource,
    env_names: &[String],
    datastores: &Datastores,
    database: &AppDatabase,
    edition: &Edition,
    enterprise: &EnterpriseContext<'_>,
    valkey: Arc<ValkeyCacheBackend>,
) -> Result<ProductionOtlpRuntime, String> {
    let db_config = database.config();
    let wal_config = WalBatcherConfig::new(WalConfig::new(telemetry_wal_dir(env)));
    let mut config = ProductionOtlpConfig::new(
        datastores.postgres.clone(),
        Some(valkey),
        wal_config,
        db_config.encryption_secret,
        db_config.previous_encryption_secret,
    );
    config.billing_enabled = crate::billing_enabled(env);
    config.subscription_plans = SubscriptionPlans::from_env(crate::env_vars(env, env_names));
    config.billing_service = billing_service(env, edition, enterprise);
    config.ingestion_disabled = telemetry_ingestion_disabled(env);
    config.shedder_settings = queue_shedder_settings(env);
    build_production_otlp_router(config)
        .map_err(|err| format!("the production OTLP runtime cannot be built: {err}"))
}

/// Builds the production OTLP HTTP/gRPC runtime for `composition` on PostgreSQL,
/// Valkey, and local-disk WAL.
pub fn build_otlp_runtime_for_composition(
    composition: &Composition,
    signing_key: &TokenSigningKey,
    valkey: Arc<ValkeyCacheBackend>,
) -> Result<ProductionOtlpRuntime, String> {
    let enterprise = EnterpriseContext::of_composition(composition, signing_key);
    build_otlp_runtime_parts(
        &composition.env,
        &composition.env_names,
        &composition.datastores,
        &composition.database,
        &composition.edition,
        &enterprise,
        valkey,
    )
}

/// Builds the production OTLP HTTP router from `context`, reusing the started
/// runtime when `Composition::mount` built one.
pub fn otlp_router(context: &Context<'_>) -> Result<Router, &'static str> {
    if let Some(runtime) = context.otlp {
        return Ok(runtime.router.clone());
    }
    let Some(valkey) = context.datastores.cache.clone() else {
        return Err(OTLP_LACKS);
    };
    let enterprise = EnterpriseContext::of(context);
    match build_otlp_runtime_parts(
        context.env,
        context.env_names,
        context.datastores,
        context.database,
        context.edition,
        &enterprise,
        valkey,
    ) {
        Ok(runtime) => Ok(runtime.router),
        Err(error) => {
            tracing::error!(%error, "the production OTLP router cannot be built");
            Err("a writable local-disk WAL directory (TELEMETRY_WAL_DIR)")
        }
    }
}

/// Shared PostgreSQL + Valkey telemetry key store with [`PgBillingProjectAdmission`]
/// used across compatible, session replay, secondary, and source map ingest surfaces.
fn telemetry_key_store(
    context: &Context<'_>,
    valkey: Arc<ValkeyCacheBackend>,
) -> Arc<PgTelemetryKeyStore> {
    let (env, pool) = (context.env, context.datastores.postgres.clone());
    let cache: Option<Arc<dyn CacheBackend>> = Some(valkey.clone());
    let pubsub: Option<Arc<dyn PubSubBackend>> = Some(valkey.clone());
    let clock: Arc<dyn CacheClock> = Arc::new(SystemClock);
    let config = context.database.config();
    let enterprise = EnterpriseContext::of(context);
    let billing_admission = Arc::new(PgBillingProjectAdmission::new(
        pool.clone(),
        crate::billing_enabled(env),
        SubscriptionPlans::from_env(crate::env_vars(env, context.env_names)),
        billing_service(env, context.edition, &enterprise),
        cache.clone(),
        clock.clone(),
    ));
    let admission = Arc::new(billing_admission.into_project_admission());
    let keys = Arc::new(PgIngestionKeys::new(
        pool,
        KeySecrets::new(config.encryption_secret, config.previous_encryption_secret),
        cache.clone(),
        pubsub.clone(),
        admission,
        clock,
    ));
    let cluster_key = ClusterKeyAuthorization::new(
        env.get_non_empty("ONEUPTIME_SECRET"),
        context.signing_key.active_key(),
        Arc::new(WrongClusterKeyLimit::new(Arc::new(
            CacheRateLimitStore::new(valkey),
        ))),
        ClientIpResolver::from_env(env),
    );
    Arc::new(PgTelemetryKeyStore::new(
        keys,
        cache,
        pubsub,
        Arc::new(cluster_key),
    ))
}

fn production_telemetry_state(
    context: &Context<'_>,
    valkey: Arc<ValkeyCacheBackend>,
) -> TelemetryState {
    let key_store = telemetry_key_store(context, Arc::clone(&valkey));
    let shedding = Arc::new(SheddingController::new());
    shedding.set_ingestion_disabled(telemetry_ingestion_disabled(context.env));
    TelemetryState::postgres(
        key_store,
        Arc::new(ClickHouseInserts::new(
            context.datastores.clickhouse.clone(),
        )),
        context.datastores.postgres.clone(),
        Some(valkey.client().clone()),
        Arc::new(BasicJwtOidcVerifier::new()),
        shedding,
    )
}

/// The compatible routes on `context`'s stores: PostgreSQL's keys with
/// [`PgBillingProjectAdmission`], Valkey invalidation, and ClickHouse.
pub fn compatible_router(context: &Context<'_>) -> Result<Router, &'static str> {
    let Some(valkey) = context.datastores.cache.clone() else {
        return Err(COMPATIBLE_LACKS);
    };
    let state = production_telemetry_state(context, valkey);
    Ok(compatible::router(state))
}

/// The secondary telemetry routes on PostgreSQL (`PgDsymStore`,
/// `PgAnalyticsAppStore`, `PgSecondaryFeedStore`, `PgJobEnqueuer`), Valkey
/// (`ValkeyDedupStore`), and ClickHouse. Keeps `/metrics/queue-size` strictly
/// under `/telemetry` so it never collides with the App's root queue-size route.
pub fn secondary_router(context: &Context<'_>) -> Result<Router, &'static str> {
    let Some(valkey) = context.datastores.cache.clone() else {
        return Err(SECONDARY_LACKS);
    };
    let state = production_telemetry_state(context, valkey);
    Ok(secondary::router(state))
}

/// The source map upload routes (`/source-maps/v1/upload` and
/// `/telemetry/source-maps/v1/upload`) backed by `PgSourceMapsStore` and `ou-blob`.
pub fn source_maps_router(context: &Context<'_>) -> Result<Router, &'static str> {
    let Some(valkey) = context.datastores.cache.clone() else {
        return Err(SOURCE_MAPS_LACKS);
    };
    let key_store = telemetry_key_store(context, valkey);
    let state = SourceMapState::postgres(
        key_store,
        context.datastores.blob.clone(),
        context.datastores.postgres.clone(),
    );
    Ok(source_maps::router(state))
}

/// The session replay routes on `context`'s stores: PostgreSQL `RumApplication`
/// policies and liveness, [`PgBillingProjectAdmission`], Valkey byte counters
/// and kill switches, `ou-blob` chunk offload, ClickHouse metadata inserts,
/// and the image's `BrowserRecorder` artifacts.
pub fn session_replay_router(context: &Context<'_>) -> Result<Router, &'static str> {
    let Some(valkey) = context.datastores.cache.clone() else {
        return Err(SESSION_REPLAY_LACKS);
    };
    let pool = context.datastores.postgres.clone();
    let key_store = telemetry_key_store(context, Arc::clone(&valkey));
    let chunk_storage = SessionReplayChunkStorage::new(
        context.datastores.blob.clone(),
        Arc::new(ClickHouseInserts::new(
            context.datastores.clickhouse.clone(),
        )),
        false,
    );
    let replay_valkey: Arc<dyn ReplayValkey> = Arc::new(ValkeyReplay::new(valkey.client().clone()));
    let clock: Arc<dyn CacheClock> = Arc::new(SystemClock);
    let gate = SessionReplayGate::new(
        Arc::new(PgSessionReplayPolicySource::new(pool.clone())),
        Some(Arc::clone(&replay_valkey)),
        Arc::clone(&clock),
    );
    let liveness: Arc<dyn ApplicationLiveness> = Arc::new(RumApplicationLiveness::new(
        pool,
        Some(Arc::clone(&replay_valkey)),
        clock,
    ));
    let artifacts = RecorderArtifacts::new(
        context
            .files
            .app()
            .join("FeatureSet")
            .join("BrowserRecorder")
            .join("public"),
    );
    let mut warnings = Vec::new();
    let settings = SessionReplaySettings::from_env(
        context.env,
        &context.database.config().encryption_secret,
        &mut warnings,
    );
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    let state = SessionReplayState::new(
        key_store,
        chunk_storage,
        gate,
        liveness,
        Some(replay_valkey),
        artifacts,
        settings,
    );
    Ok(session_replay::router(state))
}

/// The `ServerMonitorIngest` and `IncomingRequestIngest` routes backed by
/// PostgreSQL `Monitor` rows, optional Valkey edge cache & wrong-secret rate
/// limiting, and `PgJobEnqueuer`.
pub fn monitor_ingest_router(context: &Context<'_>) -> Router {
    let db_config = context.database.config();
    let key_secrets = MonitorKeySecrets::new(
        db_config.encryption_secret,
        db_config.previous_encryption_secret,
    );
    let state = MonitorIngestState::on_postgres(
        context.datastores.postgres.clone(),
        key_secrets,
        context.datastores.cache.clone(),
        context.signing_key.active_key(),
        ClientIpResolver::from_env(context.env),
    );
    monitor_ingest::router(state)
}
