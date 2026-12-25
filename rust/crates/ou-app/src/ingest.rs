//! Telemetry and monitor ingestion routes (`ou_ingest` & `ou_telemetry`):
//! - Production OTLP HTTP/gRPC (`ou_telemetry::build_production_otlp_router`):
//!   `/otlp/v1/*` and `/telemetry/otlp/v1/*` backed by PostgreSQL ingestion keys,
//!   `PgBillingProjectAdmission`, `PgValkeyBudgetGate`, `ValkeyRpmLimiter` (or
//!   `InMemoryRpmLimiter` in single-node mode), `ValkeyQueueShedder`,
//!   `PgScrubRuleStore`, `PgPipelineConfigProvider`, `LocalDiskWal`, and
//!   ClickHouse insert backpressure (`TELEMETRY_INSERT_BACKPRESSURE_KEY`).
//! - Compatible observability protocols (`ou_ingest::compatible`): Prometheus
//!   remote write, Loki, Splunk HEC, Datadog and Sentry under `/telemetry` and
//!   the root, backed by Node's PostgreSQL ingestion keys, `PgBillingProjectAdmission`,
//!   `AppCache` invalidation (Valkey in HA mode, `LocalCacheBackend` in single-node mode),
//!   and ClickHouse.
//! - Secondary telemetry protocols (`ou_ingest::secondary`): Fluentd, syslog,
//!   Firehose, Pub/Sub, Vercel, Pyroscope, change and security events,
//!   OpenLineage, dbt, Kubernetes cost, Fivetran, Airbyte, OpAMP, dSYMs,
//!   Android log sessions, and MQTT over WebSocket backed by `PgDsymStore`,
//!   `ValkeyDedupStore` (or in-process dedup ledgers in single-node mode), and
//!   `PgSecondaryFeedStore` (keeping `/metrics/queue-size` strictly under
//!   `/telemetry` so it never collides with the App's root
//!   `/metrics/queue-size`).
//! - Source Maps (`ou_ingest::source_maps`): `/source-maps/v1/upload` and
//!   `/telemetry/source-maps/v1/upload` backed by `PgSourceMapsStore` and `ou-blob`.
//! - Session Replay and Product Analytics (`ou_ingest::session_replay`,
//!   `ou_ingest::product_analytics`): `/session-replay/*` and
//!   `/telemetry/session-replay/*` backed by PostgreSQL `RumApplication`
//!   policies, Valkey or single-node `AppCache` byte counters & kill switches,
//!   `ou-blob` large chunk offload, ClickHouse metadata inserts, and the image's
//!   `BrowserRecorder` bundle.
//! - Monitor Ingest (`ou_ingest::monitor_ingest`): `ServerMonitorIngest` and
//!   `IncomingRequestIngest` backed by PostgreSQL `Monitor` rows, `AppCache`
//!   edge cache & wrong-secret rate limiting, and `PgJobEnqueuer`.

use std::collections::{HashMap, VecDeque};
use std::ffi::OsStr;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::http::{header, HeaderMap, HeaderValue, Method};
use axum::Router;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_auth::oidc::{verify_asymmetric_id_token, IdTokenValidation, Jwk, JwkSet, GOOGLE_ISSUERS};
use ou_billing::{BillingService, BillingSettings, SubscriptionPlans};
use ou_cache::{AtomicCacheBackend, CacheBackend, PubSubBackend};
use ou_config::{ConfigWarning, EnvSource};
use ou_db_ch::{
    ClickHouseClient, ClickHouseError, TelemetryWriterClient, TelemetryWriterSettings, WalConfig,
    WalRecord,
};
use ou_domain_platform::security_connections::SecurityConnections;
use ou_domain_platform::threat_intel::enricher::enrich_normalized_events;
use ou_http_kit::client::{send_pinned_request, RetryConfig};
use ou_http_kit::ssrf::SsrfPolicy;
use ou_ingest::auth::{
    parse_unverified_oidc_header, GcpOidcVerifier, OidcClaims, OidcVerifyError, SheddingController,
    TelemetryState,
};
use ou_ingest::compatible;
use ou_ingest::monitor_ingest::{self, MonitorIngestState};
use ou_ingest::pg_key_store::PgTelemetryKeyStore;
use ou_ingest::pushed_alerts::{
    PushedAlertsStored, PushedConnection, PushedConnectionAlerts, PushedConnectionRefusal,
};
use ou_ingest::replay_artifacts::RecorderArtifacts;
use ou_ingest::replay_liveness::{ApplicationLiveness, RumApplicationLiveness};
use ou_ingest::replay_policy::{PgSessionReplayPolicySource, SessionReplayGate};
use ou_ingest::replay_valkey::{
    charge_in_process, ChargeError, ReplayCounter, ReplayValkey, ValkeyError, ValkeyReplay,
};
use ou_ingest::rum_metrics::{IngestRumMetricStore, RumMetrics};
use ou_ingest::secondary::{self, ThreatStamps};
pub use ou_ingest::secondary::{MqttBroker, MqttTcpConfig, MqttTcpServerHandle};
use ou_ingest::secondary_stores::DataPipelineFirstSeen;
use ou_ingest::session_replay::{
    self, SessionReplayChunkStorage, SessionReplaySettings, SessionReplayState,
};
use ou_ingest::source_maps::{self, SourceMapState};
use ou_ingest::telemetry_writer::{
    WriterSheds, DEFAULT_WRITER_CONCURRENT_INSERTS, DEFAULT_WRITER_MAX_INFLIGHT_BYTES,
    DEFAULT_WRITER_MAX_INFLIGHT_REQUESTS,
};
use ou_monitor::incoming_request_stores::{
    incoming_request_ingest_coalesce_enabled, pending_request_limits_from_env,
    IncomingRequestLatestPayloadStore, IncomingRequestPendingStore, IncomingRequestReceivedAtStore,
    PendingRequestLimits,
};
use ou_monitor::ingest_loss::{self, IngestLossLedger, STORAGE_REFUSED};
use ou_monitor::monitor_keys::KeySecrets as MonitorKeySecrets;
use ou_realtime::RealtimeModelEventEmitter;
use ou_security::normalized_event::NormalizedEvent;
use ou_security::{
    CacheRateLimitStore, ClientIpResolver, ClusterKeyAuthorization, WrongClusterKeyLimit,
};
use ou_telemetry::drop_filter_drops::{self, DropFilterDropRecorder, PgDropCountWriter};
use ou_telemetry::key_refusals::{self, KeyRefusalRecorder, PgKeyRefusalWriter};
use ou_telemetry::scrub_rules::PgScrubRuleStore;
use ou_telemetry::wal_writer::{IngestLossSink, WalFlushObserver, WalHandoff};
use ou_telemetry::{
    build_production_otlp_router, CacheClock, KeySecrets, PgBillingProjectAdmission,
    PgIngestionKeys, ProductionOtlpConfig, ProductionOtlpRuntime, QueueShedder,
    QueueShedderSettings, ScrubRuleStore, SystemClock, TelemetryIngestionSwitch,
    ValkeyQueueShedder, ValkeyRpmLimiter, WalBatcherConfig, DEFAULT_PROJECT_QUEUE_LIMIT,
    DEFAULT_VALKEY_MEMORY_LIMIT_PERCENT,
};
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::database::AppDatabase;
use crate::datastores::{AppCache, Datastores};
use crate::edition::Edition;
use crate::enterprise::EnterpriseContext;
use crate::features::{Composition, Context};
use crate::probes::ClickHouseInserts;

/// Single-node [`ReplayValkey`] backed by [`AppCache`] (`LocalCacheBackend`)
/// when no external Valkey is configured.
#[derive(Debug)]
struct CacheReplayValkey {
    cache: Arc<AppCache>,
    /// Held while a request is charged to its counters, so each is charged
    /// after the last.
    charging: tokio::sync::Mutex<()>,
}

#[async_trait]
impl ReplayValkey for CacheReplayValkey {
    async fn get(&self, key: &str) -> Result<Option<String>, ValkeyError> {
        self.cache
            .get(key)
            .await
            .map_err(|err| ValkeyError(err.to_string()))
    }

    async fn set_if_absent(
        &self,
        key: &str,
        value: &str,
        seconds: u64,
    ) -> Result<bool, ValkeyError> {
        self.cache
            .set_if_absent(key, value.to_string(), Duration::from_secs(seconds))
            .await
            .map_err(|err| ValkeyError(err.to_string()))
    }

    async fn delete(&self, key: &str) -> Result<u64, ValkeyError> {
        self.cache
            .take(key)
            .await
            .map(|prev| u64::from(prev.is_some()))
            .map_err(|err| ValkeyError(err.to_string()))
    }

    /// Whether an erasure took a session, which is all a set is asked. Without a Valkey the
    /// erasure writes that into this process's cache (`write_erasure_tombstones_with_cache`): each
    /// session at a key of its own, as [`Self::add_members`] keeps a member, and all of a
    /// project's as a list at the set's key.
    async fn is_member(&self, key: &str, member: &str) -> Result<bool, ValkeyError> {
        if self.get(&format!("{key}:{member}")).await?.is_some() {
            return Ok(true);
        }
        let listed = self.get(key).await?;
        Ok(listed
            .and_then(|listed| serde_json::from_str::<Vec<String>>(&listed).ok())
            .is_some_and(|members| members.iter().any(|known| known == member)))
    }

    async fn charge(&self, counters: &[ReplayCounter]) -> Result<Option<usize>, ChargeError> {
        let _turn = self.charging.lock().await;
        charge_in_process(self, counters).await
    }

    async fn increment(&self, key: &str, by: i64, seconds: u64) -> Result<i64, ValkeyError> {
        let by = u64::try_from(by).map_err(|err| ValkeyError(err.to_string()))?;
        self.cache
            .increment_by_with_expiry(key, by, Duration::from_secs(seconds))
            .await
            .map(|total| i64::try_from(total).unwrap_or(i64::MAX))
            .map_err(|err| ValkeyError(err.to_string()))
    }

    /// The cache keeps no sets: each member is a key of its own.
    async fn add_members(
        &self,
        key: &str,
        members: &[String],
        seconds: u64,
    ) -> Result<Vec<bool>, ValkeyError> {
        let mut is_new = Vec::with_capacity(members.len());
        for member in members {
            let member = format!("{key}:{member}");
            is_new.push(self.set_if_absent(&member, "1", seconds).await?);
        }
        Ok(is_new)
    }
}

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

/// Memory as a directory: Docker and Kubernetes give every container 64 MiB of it, also one
/// whose file system is read-only.
const MEMORY_DIR: &str = "/dev/shm";
/// The most a log kept there holds. A server can have two logs, and each holds for a moment a
/// segment it writes anew, and two files of the rows ClickHouse refused: 60 MiB in all.
const MEMORY_WAL_MAX_BYTES: u64 = 24 * 1024 * 1024;
const MEMORY_WAL_MAX_SEGMENT_BYTES: u64 = 4 * 1024 * 1024;
const MEMORY_WAL_MAX_DEAD_LETTER_BYTES: u64 = 1024 * 1024;

/// Writes a file in `dir`, which it makes when it is not there, and takes it away again.
fn try_writing_in(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let file = dir.join(format!(".writable-{}", Uuid::new_v4()));
    std::fs::write(&file, [])?;
    std::fs::remove_file(&file)
}

/// Keeps the write-ahead log in `memory` where nothing can be written to its own directory, as
/// in a container whose file system is read-only, so the server starts there as the Node
/// release's did (#17341).
fn keep_in_memory_if_unwritable(wal: &mut WalConfig, memory: &Path) -> Result<(), String> {
    let Err(error) = try_writing_in(&wal.dir) else {
        return Ok(());
    };
    let own = wal.dir.display().to_string();
    let in_memory = memory.join(
        wal.dir
            .file_name()
            .unwrap_or(OsStr::new("oneuptime-telemetry-wal")),
    );
    try_writing_in(&in_memory).map_err(|memory_error| {
        format!(
            "OneUptime keeps telemetry in {own} until ClickHouse has stored it, and can write neither there ({error}) nor in {} ({memory_error}). Mount a volume its user can write to there, or name another directory in TELEMETRY_WAL_DIR",
            in_memory.display()
        )
    })?;
    wal.dir = in_memory;
    wal.max_total_bytes = wal.max_total_bytes.min(MEMORY_WAL_MAX_BYTES);
    wal.max_segment_bytes = wal.max_segment_bytes.min(MEMORY_WAL_MAX_SEGMENT_BYTES);
    wal.max_dead_letter_bytes = wal
        .max_dead_letter_bytes
        .min(MEMORY_WAL_MAX_DEAD_LETTER_BYTES);
    tracing::warn!(
        "OneUptime cannot write to {own} ({error}), where it keeps telemetry until ClickHouse has stored it. It keeps up to {} MiB of it in memory instead, and loses that when it stops before ClickHouse has it. Mount a volume its user can write to there, or name another directory in TELEMETRY_WAL_DIR.",
        wal.max_total_bytes / (1024 * 1024)
    );
    Ok(())
}

pub(crate) fn telemetry_ingestion_disabled(env: &EnvSource) -> bool {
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

/// The production OTLP runtime, its WAL in `wal_dir` when one is given (else
/// `TELEMETRY_WAL_DIR`).
fn build_otlp_runtime_parts(
    env: &EnvSource,
    env_names: &[String],
    datastores: &Datastores,
    database: &AppDatabase,
    edition: &Edition,
    enterprise: &EnterpriseContext<'_>,
    wal_dir: Option<PathBuf>,
) -> Result<ProductionOtlpRuntime, String> {
    let db_config = database.config();
    let wal_config = WalBatcherConfig::new(WalConfig::new(telemetry_wal_dir(env)));
    let mut config = ProductionOtlpConfig::new(
        datastores.postgres.clone(),
        datastores.server_cache(),
        wal_config,
        db_config.encryption_secret,
        db_config.previous_encryption_secret,
    );
    config.apply_env(env);
    if let Some(dir) = wal_dir {
        config.wal_config = WalBatcherConfig::from_env(dir, env);
    }
    // The root can be a volume every container of the app mounts (Docker Compose's
    // `telemetry-wal`): this process keeps its log in a directory of its own there, and takes
    // over those a stopped one left (#14872).
    config.wal_config.wal.shared_root = true;
    keep_in_memory_if_unwritable(&mut config.wal_config.wal, Path::new(MEMORY_DIR))?;
    config.billing_enabled = crate::billing_enabled(env);
    config.subscription_plans = SubscriptionPlans::from_env(crate::env_vars(env, env_names));
    config.billing_service = billing_service(env, edition, enterprise);
    config.ingestion_disabled = telemetry_ingestion_disabled(env);
    config.shedder_settings = queue_shedder_settings(env);
    config.config_versions = Some(database.telemetry_config());
    let runtime = build_production_otlp_router(config)
        .map_err(|err| format!("the production OTLP runtime cannot be built: {err}"))?;
    // What the write-ahead log took and ClickHouse refused for good is recorded as lost
    // (`TelemetryIngestLoss`): one ledger for the process.
    let ledger = ingest_loss::installed().unwrap_or_else(|| {
        let ledger = IngestLossLedger::new(datastores.postgres.clone());
        ingest_loss::install(Some(Arc::clone(&ledger)));
        ledger
    });
    runtime
        .service
        .wal_writer
        .set_loss_sink(Arc::new(LostToTheLedger(ledger)));
    if let Some(emitter) = database.realtime_model_emitter() {
        runtime
            .service
            .wal_writer
            .set_flush_observer(Arc::new(RealtimeWalFlushObserver(emitter)));
    }
    // What the projects' drop filters discard is added to each filter's row, for its page
    // (`DropFilterDropRecorder`): one recorder for the process.
    if drop_filter_drops::installed().is_none() {
        drop_filter_drops::install(Some(DropFilterDropRecorder::new(Arc::new(
            PgDropCountWriter::new(datastores.postgres.clone()),
        ))));
    }
    Ok(runtime)
}

/// The ledger of lost telemetry, as the write-ahead log hands it what ClickHouse refused.
struct LostToTheLedger(Arc<IngestLossLedger>);

impl IngestLossSink for LostToTheLedger {
    fn record_storage_refused(&self, received_at: DateTime<Utc>, batches: usize) {
        self.0.record(received_at, STORAGE_REFUSED, batches);
    }
}

/// Announces flushed analytics batches (such as `ExceptionItemV3`) on the realtime bus once
/// ClickHouse accepts them (#14120).
struct RealtimeWalFlushObserver(Arc<RealtimeModelEventEmitter>);

impl WalFlushObserver for RealtimeWalFlushObserver {
    fn on_flushed(&self, table: &str, ndjson_chunk: &[u8]) {
        self.0
            .emit_analytics_creates_from_ndjson(table, ndjson_chunk);
    }
}

/// Builds the production OTLP HTTP/gRPC runtime for `composition` on PostgreSQL,
/// optional Valkey (or in-process single-node fallbacks), and local-disk WAL.
pub fn build_otlp_runtime_for_composition(
    composition: &Composition,
    signing_key: &TokenSigningKey,
) -> Result<ProductionOtlpRuntime, String> {
    let enterprise = EnterpriseContext::of_composition(composition, signing_key);
    build_otlp_runtime_parts(
        &composition.env,
        &composition.env_names,
        &composition.datastores,
        &composition.database,
        &composition.edition,
        &enterprise,
        None,
    )
}

/// The trace ingest a process that runs no Telemetry keeps the company AI tools' conversations
/// through (#14466): the production pipeline - drop filters, the project's fail-closed scrub
/// rules, trace pipelines, retention - over a WAL of its own under `TELEMETRY_WAL_DIR`, which its
/// importer delivers as it writes
/// ([`ou_ai::llm_connections::chat_import::OtlpChatImporter::draining`]). Its background tasks
/// are not started: nothing else writes to it.
pub(crate) fn build_chat_import_otlp_service(
    composition: &Composition,
    signing_key: &TokenSigningKey,
) -> Result<Arc<ou_telemetry::OtlpIngestService>, String> {
    let enterprise = EnterpriseContext::of_composition(composition, signing_key);
    build_otlp_runtime_parts(
        &composition.env,
        &composition.env_names,
        &composition.datastores,
        &composition.database,
        &composition.edition,
        &enterprise,
        Some(telemetry_wal_dir(&composition.env).join("llm-conversations")),
    )
    .map(|runtime| runtime.service)
}

/// Builds the production OTLP HTTP router from `context`, reusing the started
/// runtime when `Composition::mount` built one.
pub fn otlp_router(context: &Context<'_>) -> Result<Router, &'static str> {
    if let Some(runtime) = context.otlp {
        return Ok(runtime.router.clone());
    }
    let enterprise = EnterpriseContext::of(context);
    match build_otlp_runtime_parts(
        context.env,
        context.env_names,
        context.datastores,
        context.database,
        context.edition,
        &enterprise,
        None,
    ) {
        Ok(runtime) => Ok(runtime.router),
        Err(error) => {
            tracing::error!(%error, "the production OTLP router cannot be built");
            Err("a writable local-disk WAL directory (TELEMETRY_WAL_DIR)")
        }
    }
}

/// Google's public OIDC signing key set (`GOOGLE_OIDC_CERTS_URL`).
pub const GOOGLE_OIDC_CERTS_URL: &str = "https://www.googleapis.com/oauth2/v3/certs";
/// Allowed clock skew on Google Pub/Sub OIDC ID tokens (`GOOGLE_OIDC_CLOCK_SKEW_SECONDS`).
pub const GOOGLE_OIDC_CLOCK_SKEW_SECONDS: i64 = 60;
/// Maximum allowed `exp - iat` lifetime for Google Pub/Sub OIDC ID tokens (`GOOGLE_OIDC_MAX_LIFETIME_SECONDS`).
pub const GOOGLE_OIDC_MAX_LIFETIME_SECONDS: i64 = 2 * 60 * 60;
/// Minimum cache TTL for Google's JWKS keys (`GOOGLE_OIDC_MIN_KEY_AGE_MS`).
pub const GOOGLE_OIDC_MIN_KEY_AGE: Duration = Duration::from_secs(5 * 60);
/// Maximum cache TTL for Google's JWKS keys (`GOOGLE_OIDC_MAX_KEY_AGE_MS`).
pub const GOOGLE_OIDC_MAX_KEY_AGE: Duration = Duration::from_secs(24 * 60 * 60);
/// Minimum interval between unknown-`kid` miss refreshes (`GOOGLE_OIDC_MISS_REFRESH_MS`).
pub const GOOGLE_OIDC_MISS_REFRESH: Duration = Duration::from_secs(60);
/// Backoff after a failed Google JWKS fetch (`GOOGLE_OIDC_FAILED_READ_RETRY_MS`).
pub const GOOGLE_OIDC_FAILED_READ_RETRY: Duration = Duration::from_secs(10);
/// Maximum verified Pub/Sub OIDC tokens cached in memory (`MAX_REMEMBERED_TOKENS`).
pub const GOOGLE_OIDC_MAX_REMEMBERED_TOKENS: usize = 10_000;
const GOOGLE_OIDC_MAX_KEYS: usize = 20;
const GOOGLE_OIDC_WARNING_INTERVAL_SECS: i64 = 60;
const GOOGLE_OIDC_MAX_RESPONSE_BYTES: usize = 256 * 1024;

/// Raw HTTP response returned by [`GoogleJwksFetcher`].
#[derive(Debug, Clone)]
pub struct GoogleJwksFetchResponse {
    /// HTTP status code.
    pub status: u16,
    /// Response body bytes.
    pub body: Vec<u8>,
    /// Optional `Cache-Control` response header value.
    pub cache_control: Option<String>,
}

/// Pluggable Google JWKS HTTP fetcher (SSRF-guarded `ou-http-kit` in production,
/// injectable in tests).
#[async_trait]
pub trait GoogleJwksFetcher: Send + Sync + std::fmt::Debug {
    /// Fetches Google's current OIDC JWKS document.
    async fn fetch(&self) -> Result<GoogleJwksFetchResponse, String>;
}

#[derive(Debug, Default)]
struct HttpGoogleJwksFetcher;

#[async_trait]
impl GoogleJwksFetcher for HttpGoogleJwksFetcher {
    async fn fetch(&self) -> Result<GoogleJwksFetchResponse, String> {
        let resolved_ips: Vec<IpAddr> = tokio::net::lookup_host(("www.googleapis.com", 443))
            .await
            .map_err(|err| format!("Failed to resolve www.googleapis.com: {err}"))?
            .map(|sa| sa.ip())
            .collect();
        let policy = SsrfPolicy {
            allowed_protocols: vec!["https".to_string()],
            allow_private_networks: false,
            allowlist: Vec::new(),
            opaque_errors: false,
        };
        let retry = RetryConfig {
            max_attempts: 1,
            base_delay: Duration::from_millis(100),
            max_delay: Duration::from_secs(1),
            request_timeout: Duration::from_secs(10),
            max_response_bytes: GOOGLE_OIDC_MAX_RESPONSE_BYTES,
        };
        let mut headers = HeaderMap::new();
        headers.insert(header::ACCEPT, HeaderValue::from_static("application/json"));
        let resp = send_pinned_request(
            &policy,
            &retry,
            Method::GET,
            GOOGLE_OIDC_CERTS_URL,
            resolved_ips,
            headers,
            None,
        )
        .await
        .map_err(|err| err.to_string())?;
        let cache_control = resp
            .headers
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok())
            .map(ToString::to_string);
        Ok(GoogleJwksFetchResponse {
            status: resp.status.as_u16(),
            body: resp.body.to_vec(),
            cache_control,
        })
    }
}

/// Parses `max-age=<seconds>` from an HTTP `Cache-Control` header (`readMaxAgeSeconds`).
pub fn read_max_age_seconds(cache_control: Option<&str>) -> Option<u64> {
    let header_value = cache_control?;
    for directive in header_value.split(',') {
        let mut pieces = directive.trim().splitn(2, '=');
        let name = pieces.next().unwrap_or("").trim();
        let raw_value = pieces.next().unwrap_or("").trim();
        if name.eq_ignore_ascii_case("max-age") && !raw_value.is_empty() {
            if let Ok(seconds) = raw_value.parse::<f64>() {
                if seconds.is_finite() && seconds >= 0.0 {
                    return Some(seconds as u64);
                }
            }
        }
    }
    None
}

#[derive(Debug, Default)]
struct GoogleJwksCacheState {
    keys: HashMap<String, Jwk>,
    keys_expire_at: Option<DateTime<Utc>>,
    keys_read_at: Option<DateTime<Utc>>,
    last_failure_at: Option<DateTime<Utc>>,
    last_failure: String,
    last_warned_at: Option<DateTime<Utc>>,
}

#[derive(Debug)]
struct VerifiedOidcTokenCache {
    entries: HashMap<String, (OidcClaims, f64)>,
    order: VecDeque<String>,
    max_entries: usize,
}

impl VerifiedOidcTokenCache {
    fn new(max_entries: usize) -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            max_entries: max_entries.max(1),
        }
    }

    fn get_valid(&mut self, token_hash: &str, now_seconds: f64) -> Option<OidcClaims> {
        let valid = self.entries.get(token_hash).map(|(claims, exp)| {
            (
                *exp + GOOGLE_OIDC_CLOCK_SKEW_SECONDS as f64 > now_seconds,
                claims.clone(),
            )
        });
        match valid {
            Some((true, claims)) => Some(claims),
            Some((false, _)) => {
                self.entries.remove(token_hash);
                None
            }
            None => None,
        }
    }

    fn insert(&mut self, token_hash: String, claims: OidcClaims, expires_at_seconds: f64) {
        if let Some(existing) = self.entries.get_mut(&token_hash) {
            *existing = (claims, expires_at_seconds);
            return;
        }
        while self.entries.len() >= self.max_entries {
            let Some(oldest) = self.order.pop_front() else {
                self.entries.clear();
                break;
            };
            self.entries.remove(&oldest);
        }
        self.order.push_back(token_hash.clone());
        self.entries
            .insert(token_hash, (claims, expires_at_seconds));
    }
}

/// Production Google OIDC JWT verifier matching Node's `GoogleOidcTokens`:
/// RS256-only signature verification via `ou-auth` (`aws-lc-rs`), Google JWKS
/// caching with `Cache-Control` `max-age` clamped to `[5m, 24h]`, 60s unknown-`kid`
/// miss refresh throttle, 10s outage backoff, fail-closed `Unavailable` (503) when
/// keys cannot be fetched, and bounded verified-token SHA-256 caching.
pub struct GoogleJwksOidcVerifier {
    fetcher: Arc<dyn GoogleJwksFetcher>,
    clock: Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>,
    jwks_state: Mutex<GoogleJwksCacheState>,
    refresh_lock: tokio::sync::Mutex<()>,
    verified: Mutex<VerifiedOidcTokenCache>,
}

impl std::fmt::Debug for GoogleJwksOidcVerifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GoogleJwksOidcVerifier")
            .field("fetcher", &self.fetcher)
            .finish_non_exhaustive()
    }
}

impl GoogleJwksOidcVerifier {
    /// Creates the production verifier fetching Google's public JWKS over SSRF-guarded HTTPS.
    pub fn production() -> Self {
        Self::with_fetcher_and_clock(
            Arc::new(HttpGoogleJwksFetcher),
            Arc::new(Utc::now),
            GOOGLE_OIDC_MAX_REMEMBERED_TOKENS,
        )
    }

    /// Creates a verifier with custom JWKS fetcher, clock, and token cache cap (for tests).
    pub fn with_fetcher_and_clock(
        fetcher: Arc<dyn GoogleJwksFetcher>,
        clock: Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>,
        max_remembered_tokens: usize,
    ) -> Self {
        Self {
            fetcher,
            clock,
            jwks_state: Mutex::new(GoogleJwksCacheState {
                last_failure: "Google's keys could not be read.".to_string(),
                ..GoogleJwksCacheState::default()
            }),
            refresh_lock: tokio::sync::Mutex::new(()),
            verified: Mutex::new(VerifiedOidcTokenCache::new(max_remembered_tokens)),
        }
    }

    fn log_unavailable_throttled(&self, now: DateTime<Utc>, why: &str) {
        let mut guard = self.jwks_state.lock();
        let should_log = guard.last_warned_at.is_none_or(|prev| {
            now.signed_duration_since(prev)
                >= ChronoDuration::seconds(GOOGLE_OIDC_WARNING_INTERVAL_SECS)
        });
        if should_log {
            guard.last_warned_at = Some(now);
            tracing::warn!(
                reason = %why,
                "Google's token keys could not be read, so no Pub/Sub push is taken until they are"
            );
        }
    }

    fn record_fetch_failure(&self, now: DateTime<Utc>, why: String) -> bool {
        let mut guard = self.jwks_state.lock();
        guard.last_failure_at = Some(now);
        guard.last_failure = why;
        if !guard.keys.is_empty() {
            let extend_until = now
                + ChronoDuration::from_std(GOOGLE_OIDC_FAILED_READ_RETRY)
                    .unwrap_or_else(|_| ChronoDuration::seconds(10));
            guard.keys_expire_at = Some(match guard.keys_expire_at {
                Some(existing) if existing > extend_until => existing,
                _ => extend_until,
            });
            return true;
        }
        false
    }

    async fn fetch_and_update(&self, now: DateTime<Utc>) -> bool {
        self.jwks_state.lock().keys_read_at = Some(now);
        let response = match self.fetcher.fetch().await {
            Ok(resp) => resp,
            Err(err) => return self.record_fetch_failure(now, err),
        };
        if response.status != 200 {
            return self.record_fetch_failure(
                now,
                format!("Google answered {} without a key set.", response.status),
            );
        }
        let parsed_body: Value = match serde_json::from_slice(&response.body) {
            Ok(v) => v,
            Err(_) => {
                return self.record_fetch_failure(
                    now,
                    "Google answered 200 without a key set.".to_string(),
                );
            }
        };
        let Some(entries) = parsed_body.get("keys").and_then(Value::as_array) else {
            return self
                .record_fetch_failure(now, "Google answered 200 without a key set.".to_string());
        };

        let mut keys = HashMap::new();
        for entry in entries.iter().take(GOOGLE_OIDC_MAX_KEYS) {
            let Ok(jwk) = serde_json::from_value::<Jwk>(entry.clone()) else {
                continue;
            };
            let Some(kid) = jwk.kid.as_deref().filter(|k| !k.is_empty()) else {
                continue;
            };
            if jwk.kty != "RSA"
                || jwk.alg.as_deref().is_some_and(|a| a != "RS256")
                || jwk.key_use.as_deref().is_some_and(|u| u != "sig")
                || jwk.n.as_deref().is_none_or(str::is_empty)
                || jwk.e.as_deref().is_none_or(str::is_empty)
            {
                continue;
            }
            keys.insert(kid.to_string(), jwk);
        }

        if keys.is_empty() {
            return self.record_fetch_failure(
                now,
                "Google's key set held no RSA signing key.".to_string(),
            );
        }

        let max_age_secs = read_max_age_seconds(response.cache_control.as_deref()).unwrap_or(0);
        let ttl = Duration::from_secs(max_age_secs)
            .clamp(GOOGLE_OIDC_MIN_KEY_AGE, GOOGLE_OIDC_MAX_KEY_AGE);
        let ttl_chrono =
            ChronoDuration::from_std(ttl).unwrap_or_else(|_| ChronoDuration::minutes(5));

        let mut guard = self.jwks_state.lock();
        guard.keys = keys;
        guard.last_failure_at = None;
        guard.keys_expire_at = Some(now + ttl_chrono);
        true
    }

    async fn get_key(&self, kid: &str, now: DateTime<Utc>) -> Result<Option<Jwk>, OidcVerifyError> {
        let retry_backoff = ChronoDuration::from_std(GOOGLE_OIDC_FAILED_READ_RETRY)
            .unwrap_or_else(|_| ChronoDuration::seconds(10));
        let miss_interval = ChronoDuration::from_std(GOOGLE_OIDC_MISS_REFRESH)
            .unwrap_or_else(|_| ChronoDuration::seconds(60));

        enum Action {
            Return(Option<Jwk>),
            UnavailableNow(String),
            RefreshExpired,
            RefreshOnMiss,
        }

        let decide = |guard: &GoogleJwksCacheState| -> Action {
            let has_keys =
                !guard.keys.is_empty() && guard.keys_expire_at.is_some_and(|expires| now < expires);
            if !has_keys {
                if guard.keys.is_empty()
                    && guard
                        .last_failure_at
                        .is_some_and(|failed| now.signed_duration_since(failed) < retry_backoff)
                {
                    return Action::UnavailableNow(
                        "Google's keys could not be read moments ago.".to_string(),
                    );
                }
                return Action::RefreshExpired;
            }
            if let Some(jwk) = guard.keys.get(kid) {
                return Action::Return(Some(jwk.clone()));
            }
            if guard
                .keys_read_at
                .is_none_or(|read| now.signed_duration_since(read) >= miss_interval)
            {
                return Action::RefreshOnMiss;
            }
            Action::Return(None)
        };

        let first = {
            let guard = self.jwks_state.lock();
            decide(&guard)
        };

        match first {
            Action::Return(jwk) => Ok(jwk),
            Action::UnavailableNow(why) => {
                self.log_unavailable_throttled(now, &why);
                Err(OidcVerifyError::Unavailable(
                    "Google's keys could not be read".to_string(),
                ))
            }
            Action::RefreshExpired | Action::RefreshOnMiss => {
                let _lock = self.refresh_lock.lock().await;
                let second = {
                    let guard = self.jwks_state.lock();
                    decide(&guard)
                };
                match second {
                    Action::Return(jwk) => Ok(jwk),
                    Action::UnavailableNow(why) => {
                        self.log_unavailable_throttled(now, &why);
                        Err(OidcVerifyError::Unavailable(
                            "Google's keys could not be read".to_string(),
                        ))
                    }
                    Action::RefreshExpired => {
                        if !self.fetch_and_update(now).await {
                            let why = self.jwks_state.lock().last_failure.clone();
                            self.log_unavailable_throttled(now, &why);
                            return Err(OidcVerifyError::Unavailable(
                                "Google's keys could not be read".to_string(),
                            ));
                        }
                        Ok(self.jwks_state.lock().keys.get(kid).cloned())
                    }
                    Action::RefreshOnMiss => {
                        let _ = self.fetch_and_update(now).await;
                        Ok(self.jwks_state.lock().keys.get(kid).cloned())
                    }
                }
            }
        }
    }

    /// Verifies a Google Pub/Sub OIDC bearer token at timestamp `now`.
    pub async fn verify_at(
        &self,
        token: &str,
        now: DateTime<Utc>,
    ) -> Result<OidcClaims, OidcVerifyError> {
        let now_seconds = now.timestamp_millis() as f64 / 1000.0;
        let token_hash = hex::encode(Sha256::digest(token.as_bytes()));
        if let Some(remembered) = self.verified.lock().get_valid(&token_hash, now_seconds) {
            return Ok(remembered);
        }

        let Some(parsed) = parse_unverified_oidc_header(token) else {
            return Err(OidcVerifyError::Invalid("not a token".to_string()));
        };
        if parsed.alg != "RS256" || parsed.kid.is_empty() || parsed.kid.len() > 128 {
            return Err(OidcVerifyError::Invalid(
                "not signed with RS256 by a named key".to_string(),
            ));
        }
        let Some(jwk) = self.get_key(&parsed.kid, now).await? else {
            return Err(OidcVerifyError::Invalid(
                "signed by a key Google does not publish".to_string(),
            ));
        };
        if parsed.audience.is_empty() {
            return Err(OidcVerifyError::Invalid(
                "for no verified email and audience".to_string(),
            ));
        }

        let allowed_algs = [String::from("RS256")];
        let validation = IdTokenValidation {
            allowed_algs: &allowed_algs,
            expected_issuers: GOOGLE_ISSUERS,
            expected_audience: &parsed.audience,
            expected_nonce: None,
            clock_tolerance_seconds: GOOGLE_OIDC_CLOCK_SKEW_SECONDS,
            now: Some(now),
        };
        let claims_map =
            verify_asymmetric_id_token(token, &JwkSet { keys: vec![jwk] }, &validation)
                .map_err(|err| OidcVerifyError::Invalid(err.to_string()))?;

        let audience = claims_map
            .get("aud")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                OidcVerifyError::Invalid("for no verified email and audience".to_string())
            })?
            .to_string();
        let email = claims_map
            .get("email")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                OidcVerifyError::Invalid("for no verified email and audience".to_string())
            })?
            .to_string();
        let email_verified = claims_map
            .get("email_verified")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !email_verified {
            return Err(OidcVerifyError::Invalid(
                "for no verified email and audience".to_string(),
            ));
        }
        let exp = claims_map
            .get("exp")
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite())
            .ok_or_else(|| OidcVerifyError::Invalid("expired, or not yet valid".to_string()))?;
        let iat = claims_map
            .get("iat")
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite())
            .ok_or_else(|| OidcVerifyError::Invalid("expired, or not yet valid".to_string()))?;

        let skew = GOOGLE_OIDC_CLOCK_SKEW_SECONDS as f64;
        if exp + skew <= now_seconds
            || iat - skew > now_seconds
            || exp - iat > GOOGLE_OIDC_MAX_LIFETIME_SECONDS as f64
        {
            return Err(OidcVerifyError::Invalid(
                "expired, or not yet valid".to_string(),
            ));
        }

        let claims = OidcClaims { audience, email };
        self.verified.lock().insert(token_hash, claims.clone(), exp);
        Ok(claims)
    }
}

#[async_trait]
impl GcpOidcVerifier for GoogleJwksOidcVerifier {
    async fn verify(&self, token: &str) -> Result<OidcClaims, String> {
        self.verify_for_stream(token)
            .await
            .map_err(|err| err.to_string())
    }

    async fn verify_for_stream(&self, token: &str) -> Result<OidcClaims, OidcVerifyError> {
        self.verify_at(token, (self.clock)()).await
    }
}

/// Shared PostgreSQL + `AppCache` telemetry key store with [`PgBillingProjectAdmission`]
/// used across compatible, session replay, secondary, and source map ingest surfaces.
fn telemetry_key_store(context: &Context<'_>) -> Arc<PgTelemetryKeyStore> {
    let (env, pool) = (context.env, context.datastores.postgres.clone());
    let app_cache = context.datastores.app_cache();
    let cache: Option<Arc<dyn CacheBackend>> = Some(context.datastores.cache_backend());
    let pubsub: Option<Arc<dyn PubSubBackend>> = Some(context.datastores.pubsub_backend());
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
    // Each refusal of a key this process knows is written to its row, for the key's page
    // (`TelemetryIngestRefusalRecorder`): one recorder for the process.
    if key_refusals::installed().is_none() {
        key_refusals::install(Some(KeyRefusalRecorder::new(Arc::new(
            PgKeyRefusalWriter::new(pool.clone()),
        ))));
    }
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
            CacheRateLimitStore::new(app_cache),
        ))),
        ClientIpResolver::from_env(env),
    );
    let mut store = PgTelemetryKeyStore::new(keys, cache, pubsub, Arc::new(cluster_key));
    if let Some(valkey) = &context.datastores.cache {
        store = store.with_rate_limiter(Arc::new(ValkeyRpmLimiter::new(valkey.client().clone())));
    }
    Arc::new(store)
}

/// The project's data pipeline owner rules, applied to each pipeline the ingest records for the
/// first time, as OneUptime, through the app's shared service - whose hooks the owners it adds
/// run (`DataPipelineService.onCreateSuccess`, #14522).
#[derive(Debug)]
pub struct DataPipelineOwnerRules {
    service: Arc<ou_db_pg::PgService>,
}

impl DataPipelineOwnerRules {
    /// The rules, applied through `service`.
    pub fn new(service: Arc<ou_db_pg::PgService>) -> Self {
        Self { service }
    }
}

#[async_trait::async_trait]
impl DataPipelineFirstSeen for DataPipelineOwnerRules {
    async fn first_seen(&self, project_id: &str, pipeline_id: &str) {
        ou_model_hooks::resource_rules::NewResourceRules::new(
            Arc::clone(&self.service),
            ou_model_hooks::DashboardUrl::default(),
        )
        .apply("DataPipeline", project_id, pipeline_id)
        .await;
    }
}

/// The project's security connections, as the ingest hands them the alerts a product sends
/// through its connection (`PushedConnectionAlerts`, #11158).
#[derive(Debug)]
pub struct ConnectionPushedAlerts {
    connections: SecurityConnections,
}

impl ConnectionPushedAlerts {
    /// The connections of `connections`.
    pub fn new(connections: SecurityConnections) -> Self {
        Self { connections }
    }
}

#[async_trait]
impl PushedConnectionAlerts for ConnectionPushedAlerts {
    async fn find_connection(
        &self,
        project_id: Uuid,
        connection_id: &str,
    ) -> Result<PushedConnection, PushedConnectionRefusal> {
        match self
            .connections
            .find_pushed_connection(project_id, connection_id)
            .await
        {
            Ok(Ok(found)) => Ok(PushedConnection {
                id: found.id,
                format: found.format(),
            }),
            Ok(Err(refusal)) => Err(PushedConnectionRefusal::Refused(refusal.to_string())),
            Err(error) => {
                tracing::error!(%project_id, error = %error, "PushedConnectionAlerts: the connection a request names could not be read");
                Err(PushedConnectionRefusal::Unavailable(
                    "The connection this request names could not be read. Send the alerts again."
                        .to_string(),
                ))
            }
        }
    }

    async fn receive(
        &self,
        project_id: Uuid,
        connection: &PushedConnection,
        events: Vec<NormalizedEvent>,
    ) -> Result<PushedAlertsStored, String> {
        match self
            .connections
            .receive_pushed_alerts(project_id, connection.id, events)
            .await
        {
            Ok(result) => Ok(PushedAlertsStored { rows: result.rows }),
            Err(error) => {
                tracing::error!(%project_id, connection_id = %connection.id, error = %error, "PushedConnectionAlerts: the alerts of a connection could not be stored");
                Err("The alerts could not be stored. Send them again.".to_string())
            }
        }
    }
}

/// The projects' threat intelligence, as the ingest marks the security events sent to it.
#[derive(Debug)]
struct ProjectThreatStamps {
    clickhouse: ClickHouseClient,
}

#[async_trait]
impl ThreatStamps for ProjectThreatStamps {
    async fn stamp(&self, project_id: Uuid, events: &mut [NormalizedEvent]) {
        enrich_normalized_events(&self.clickhouse, project_id, events).await;
    }
}

/// The security connections the ingest hands a product's alerts to, with what the workers' own
/// runs have.
fn pushed_connection_alerts(context: &Context<'_>) -> Arc<ConnectionPushedAlerts> {
    let cache: Arc<dyn CacheBackend> = context.datastores.app_cache();
    let mut deps = ExecutorDeps::new(
        context.datastores.postgres.clone(),
        context.database.service(),
        cache,
    )
    .with_clickhouse(context.datastores.clickhouse.clone())
    .with_env(context.env.clone())
    .with_billing_enabled(crate::billing_enabled(context.env))
    .with_enterprise_features(crate::licensing::server_features(
        context.edition.is_enterprise(),
        crate::billing_enabled(context.env),
        context.database.licensing(),
    ))
    .with_trial_gate(context.database.trial_gate());
    if let Some(valkey) = &context.datastores.cache {
        deps = deps.with_valkey(Arc::clone(valkey));
    }
    Arc::new(ConnectionPushedAlerts::new(SecurityConnections::new(deps)))
}

fn production_telemetry_state(context: &Context<'_>) -> TelemetryState {
    let key_store = telemetry_key_store(context);
    let shedding = Arc::new(SheddingController::new());
    shedding.set_ingestion_disabled(telemetry_ingestion_disabled(context.env));
    let queue_shedder: Arc<dyn QueueShedder> = match context.otlp {
        Some(runtime) => Arc::clone(&runtime.shedder) as Arc<dyn QueueShedder>,
        None => Arc::new(ValkeyQueueShedder::new(
            Some(context.datastores.postgres.clone()),
            context
                .datastores
                .cache
                .as_ref()
                .map(|valkey| valkey.client().clone()),
            queue_shedder_settings(context.env),
        )),
    };
    shedding.set_queue_shedder(Some(queue_shedder));
    let mut state = TelemetryState::postgres(
        key_store,
        Arc::new(
            ClickHouseInserts::new(context.datastores.clickhouse.clone())
                .with_realtime(context.database.realtime_model_emitter()),
        ),
        context.datastores.postgres.clone(),
        context
            .datastores
            .cache
            .as_ref()
            .map(|valkey| valkey.client().clone()),
        Arc::new(GoogleJwksOidcVerifier::production()),
        shedding,
    )
    .with_vercel_marketplace_client_secret(
        context
            .env
            .get_non_empty("VERCEL_MARKETPLACE_CLIENT_SECRET"),
    )
    .with_data_pipeline_first_seen(Arc::new(DataPipelineOwnerRules::new(
        context.database.service(),
    )))
    .with_pushed_connection_alerts(pushed_connection_alerts(context))
    .with_threat_stamps(Arc::new(ProjectThreatStamps {
        clickhouse: context.datastores.clickhouse.clone(),
    }));
    if let Some(runtime) = context.otlp {
        state = state
            .with_otlp_service(Arc::clone(&runtime.service))
            .with_budget_gate(Arc::clone(&runtime.service.budget_gate));
    }
    state
}

/// What a telemetry writer takes at once: the posts and the bytes of them it
/// holds (`TELEMETRY_WRITER_MAX_INFLIGHT_REQUESTS`,
/// `TELEMETRY_WRITER_MAX_INFLIGHT_BYTES`), and the posts it inserts
/// (`TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS`).
struct TelemetryWriterLimits {
    max_inflight_requests: usize,
    max_inflight_bytes: u64,
    concurrent_inserts: usize,
}

impl TelemetryWriterLimits {
    fn from_env(env: &EnvSource, warnings: &mut Vec<ConfigWarning>) -> Self {
        let whole = |key: &str, default: usize, warnings: &mut Vec<ConfigWarning>| {
            let fallback = i64::try_from(default).unwrap_or(i64::MAX);
            let value = env.parse_int(key, fallback, Some(1), None, warnings);
            usize::try_from(value).unwrap_or(default)
        };
        let bytes = usize::try_from(DEFAULT_WRITER_MAX_INFLIGHT_BYTES).unwrap_or(usize::MAX);
        Self {
            max_inflight_requests: whole(
                "TELEMETRY_WRITER_MAX_INFLIGHT_REQUESTS",
                DEFAULT_WRITER_MAX_INFLIGHT_REQUESTS,
                warnings,
            ),
            max_inflight_bytes: u64::try_from(whole(
                "TELEMETRY_WRITER_MAX_INFLIGHT_BYTES",
                bytes,
                warnings,
            ))
            .unwrap_or(u64::MAX),
            // The ClickHouse client says what is wrong with this one.
            concurrent_inserts: whole(
                "TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS",
                DEFAULT_WRITER_CONCURRENT_INSERTS,
                &mut Vec::new(),
            ),
        }
    }

    /// Holds the telemetry writer of `state` to them.
    fn hold(&self, state: TelemetryState) -> TelemetryState {
        state
            .shedding
            .set_writer_limits(self.max_inflight_requests, self.max_inflight_bytes);
        state.with_writer_concurrent_inserts(self.concurrent_inserts)
    }
}

/// The ClickHouse client that drains the write-ahead log of `composition`:
/// through the telemetry writers when `TELEMETRY_WRITER_URL` names them
/// (#14694), else into ClickHouse itself.
pub(crate) fn wal_delivery_client(
    composition: &Composition,
    signing_key: &TokenSigningKey,
) -> Result<ClickHouseClient, String> {
    let client = composition.datastores.clickhouse.clone();
    let mut warnings = Vec::new();
    let settings = TelemetryWriterSettings::from_env(&composition.env, &mut warnings);
    log_setting_warnings(&warnings);
    let Some(settings) = settings else {
        return Ok(client);
    };
    let cluster_key = installation_cluster_key(composition, signing_key);
    let writer = TelemetryWriterClient::new(settings, &cluster_key)
        .map_err(|error| format!("TELEMETRY_WRITER_URL: {error}"))?;
    tracing::info!(
        url = writer.url(),
        "Telemetry is posted to the telemetry writers (TELEMETRY_WRITER_URL), which insert it into ClickHouse."
    );
    Ok(client.delivering_through(writer))
}

/// The key this installation's processes present to each other's internal routes.
fn installation_cluster_key(composition: &Composition, signing_key: &TokenSigningKey) -> String {
    let limits = CacheRateLimitStore::new(composition.datastores.app_cache());
    ClusterKeyAuthorization::new(
        composition.env.get_non_empty("ONEUPTIME_SECRET"),
        signing_key.active_key(),
        Arc::new(WrongClusterKeyLimit::new(Arc::new(limits))),
        ClientIpResolver::from_env(&composition.env),
    )
    .installation_cluster_key()
}

/// Where this process hands what its telemetry log still holds as it stops, when ClickHouse
/// did not take it: the replicas `TELEMETRY_WAL_HANDOFF_URL` names (#14872), which the Helm
/// chart sets to the Service of the pod's own Deployment. `None` without it.
pub(crate) fn wal_handoff(
    composition: &Composition,
    signing_key: &TokenSigningKey,
) -> Result<Option<Arc<dyn WalHandoff>>, String> {
    let mut warnings = Vec::new();
    let settings = TelemetryWriterSettings::handoff_from_env(&composition.env, &mut warnings);
    log_setting_warnings(&warnings);
    let Some(settings) = settings else {
        return Ok(None);
    };
    let cluster_key = installation_cluster_key(composition, signing_key);
    let replicas = TelemetryWriterClient::new(settings, &cluster_key)
        .map_err(|error| format!("TELEMETRY_WAL_HANDOFF_URL: {error}"))?;
    tracing::info!(
        url = replicas.url(),
        "As it stops, this process hands the telemetry ClickHouse did not take to another replica (TELEMETRY_WAL_HANDOFF_URL)."
    );
    Ok(Some(Arc::new(HandOffToReplicas(replicas))))
}

/// How many replicas a stopping process asks to take a batch: one that refuses it - the post
/// came back to this process, or its log is full - is followed by another, on a new connection.
const HANDOFF_ATTEMPTS: usize = 3;

/// Hands a stopping process's telemetry to another replica's `/telemetry-writer/handoff`.
struct HandOffToReplicas(TelemetryWriterClient);

#[async_trait]
impl WalHandoff for HandOffToReplicas {
    async fn hand_off(&self, record: &WalRecord, from: &str) -> Result<(), ClickHouseError> {
        let mut refused = None;
        for _ in 0..HANDOFF_ATTEMPTS {
            match self.0.hand_off(&record.table, &record.payload, from).await {
                Ok(()) => return Ok(()),
                Err(error) => refused = Some(error),
            }
        }
        Err(refused.unwrap_or_else(|| {
            ClickHouseError::Http("no replica took the telemetry handed off".to_string())
        }))
    }
}

/// Builds the production MQTT v3.1.1 broker backed by PostgreSQL ingestion keys,
/// ClickHouse insert fallback, and the shared production [`ou_telemetry::OtlpIngestService`]
/// (`#14435`).
pub fn build_mqtt_broker(context: &Context<'_>) -> Arc<MqttBroker> {
    let mqtt_cfg = MqttTcpConfig::from_env(context.env);
    let key_store = telemetry_key_store(context);
    let ingest_buffer = Arc::new(
        ClickHouseInserts::new(context.datastores.clickhouse.clone())
            .with_realtime(context.database.realtime_model_emitter()),
    );
    let broker = MqttBroker::new(key_store, ingest_buffer, mqtt_cfg.max_connections);
    // Each publish is dropped while telemetry ingestion is switched off, as every route's is:
    // the OTLP service's switch, or the setting's.
    let broker = match context.otlp {
        Some(runtime) => broker.with_otlp_service(Arc::clone(&runtime.service)),
        None => broker.with_ingestion_switch(Arc::new(TelemetryIngestionSwitch::new(
            telemetry_ingestion_disabled(context.env),
        ))),
    };
    Arc::new(broker)
}

/// The compatible routes on `context`'s stores: PostgreSQL's keys with
/// [`PgBillingProjectAdmission`], `AppCache` invalidation, and ClickHouse.
pub fn compatible_router(context: &Context<'_>) -> Router {
    let state = production_telemetry_state(context);
    compatible::router(state)
}

/// The secondary telemetry routes on PostgreSQL (`PgDsymStore`,
/// `PgSecondaryFeedStore`, `PgJobEnqueuer`), Valkey (`ValkeyDedupStore`) or
/// single-node dedup ledgers, and ClickHouse. Keeps
/// `/metrics/queue-size` strictly under `/telemetry` so it never collides with
/// the App's root queue-size route. A dSYM upload carries at most
/// `SOURCE_MAP_MAX_FILES_PER_REQUEST` files (#14400). Product analytics
/// batches are session replay's (`session_replay_router`), which remembers a
/// batch id `PRODUCT_ANALYTICS_BATCH_CLAIM_TTL_SECONDS`. The telemetry
/// writers' own endpoint is among them (#14694).
pub fn secondary_router(context: &Context<'_>) -> Router {
    let mut warnings = Vec::new();
    let writer = TelemetryWriterLimits::from_env(context.env, &mut warnings);
    log_setting_warnings(&warnings);
    // The source map routes say what is wrong with these settings.
    let upload_limits = ou_config::SourceMapLimits::from_env(context.env, &mut Vec::new());
    let state = production_telemetry_state(context)
        .with_upload_max_files_per_request(upload_limits.max_files_per_request)
        .with_writer_sheds(WriterSheds::counted_in(context.datastores.app_cache()));
    // A process that posts its own batches to the writers takes none.
    let forwards = TelemetryWriterSettings::from_env(context.env, &mut Vec::new()).is_some();
    state.shedding.set_writer_forwarding_enabled(forwards);
    secondary::router(writer.hold(state))
}

/// The source map upload routes (`/source-maps/v1/upload` and
/// `/telemetry/source-maps/v1/upload`) backed by `PgSourceMapsStore` and
/// `ou-blob`, held to the `SOURCE_MAP_*` limits (#14400).
pub fn source_maps_router(context: &Context<'_>) -> Router {
    let mut warnings = Vec::new();
    let limits = ou_config::SourceMapLimits::from_env(context.env, &mut warnings);
    log_setting_warnings(&warnings);
    let key_store = telemetry_key_store(context);
    let state = SourceMapState::postgres(
        key_store,
        context.datastores.blob.clone(),
        context.datastores.postgres.clone(),
    )
    .with_ingestion_disabled(telemetry_ingestion_disabled(context.env))
    .with_limits(limits);
    source_maps::router(state)
}

/// Says, at start, each setting that was not usable and what is used instead.
fn log_setting_warnings(warnings: &[ConfigWarning]) {
    for warning in warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
}

/// The session replay routes on `context`'s stores: PostgreSQL `RumApplication`
/// policies and liveness, [`PgBillingProjectAdmission`], Valkey or single-node
/// `AppCache` byte counters and kill switches, `ou-blob` chunk offload,
/// ClickHouse metadata inserts, and the image's `BrowserRecorder` artifacts.
pub fn session_replay_router(context: &Context<'_>) -> Router {
    let pool = context.datastores.postgres.clone();
    let key_store = telemetry_key_store(context);
    let blob_explicit = crate::datastores::blob_store_is_explicitly_configured(context.env);
    let mut chunk_storage = SessionReplayChunkStorage::new(
        context.datastores.blob.clone(),
        Arc::new(ClickHouseInserts::new(
            context.datastores.clickhouse.clone(),
        )),
        false,
    )
    .with_cache(context.datastores.server_cache());
    if !blob_explicit {
        // Without an explicitly configured persistent blob store, keep replay chunks
        // durably inside ClickHouse (`RumSessionChunkV1.payload`) as Node did, rather
        // than offloading >64 KiB chunks to an ephemeral container temp directory (#14396).
        tracing::warn!(
            "BLOB_STORE_BACKEND / BLOB_STORE_LOCAL_DIR not configured; keeping session replay chunks inline in ClickHouse so restarts and multiple replicas never lose recordings"
        );
        chunk_storage = chunk_storage.with_threshold(usize::MAX);
    }
    let replay_valkey: Arc<dyn ReplayValkey> = match &context.datastores.cache {
        Some(valkey) => Arc::new(ValkeyReplay::new(valkey.client().clone())),
        None => Arc::new(CacheReplayValkey {
            cache: context.datastores.app_cache(),
            charging: tokio::sync::Mutex::new(()),
        }),
    };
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
    // The projects' log scrub rules, as the OTLP logs read them (one cache), which every
    // recording is run through before it is kept.
    let scrub_rules: Arc<dyn ScrubRuleStore> = match context.otlp {
        Some(otlp) => Arc::clone(&otlp.service.scrub_store),
        None => {
            let clock: Arc<dyn CacheClock> = Arc::new(SystemClock);
            Arc::new(PgScrubRuleStore::new(
                context.datastores.postgres.clone(),
                context.database.telemetry_config(),
                clock,
            ))
        }
    };
    let state = state.with_scrub_rules(scrub_rules);
    session_replay::router(match context.rum_metrics {
        Some(metrics) => state.with_rum_metrics(Arc::clone(metrics)),
        None => state,
    })
}

/// What the recorders' ingest writes to the metric store of RUM applications:
/// inserted as it comes, kept as long as `runtime`'s ingest keeps metrics, and
/// named in its catalog.
pub fn rum_metrics(datastores: &Datastores, runtime: &ProductionOtlpRuntime) -> RumMetrics {
    let inserts = ClickHouseInserts::new(datastores.clickhouse.clone());
    RumMetrics::new(Arc::new(IngestRumMetricStore::new(
        Arc::new(inserts),
        Some(Arc::clone(&runtime.service)),
    )))
}

/// What the ingest endpoint (`ou-ingest`) and the monitor workers (`ou-monitor`) keep of
/// incoming requests: made once, since both use the same maps on a server without Valkey (#14207).
#[derive(Debug, Clone)]
pub struct IncomingRequestStores {
    /// Per-monitor waiting-request list (`IncomingRequestPendingStore`).
    pub pending: IncomingRequestPendingStore,
    /// Per-monitor edge arrival-time tracker (`IncomingRequestReceivedAtStore`).
    pub received_at: IncomingRequestReceivedAtStore,
    /// Legacy coalesced payload store (`IncomingRequestLatestPayloadStore`).
    pub latest_payload: IncomingRequestLatestPayloadStore,
}

impl IncomingRequestStores {
    /// The stores in Valkey, where there is one. Without, the requests that wait for their turn
    /// are kept in PostgreSQL, and the rest in this process.
    pub fn for_datastores(datastores: &Datastores) -> Self {
        match &datastores.cache {
            Some(valkey) => Self {
                pending: IncomingRequestPendingStore::valkey(
                    valkey.client().clone(),
                    PendingRequestLimits::default(),
                ),
                received_at: IncomingRequestReceivedAtStore::valkey(valkey.client().clone()),
                latest_payload: IncomingRequestLatestPayloadStore::valkey(valkey.client().clone()),
            },
            None => Self {
                pending: IncomingRequestPendingStore::postgres(
                    datastores.postgres.clone(),
                    PendingRequestLimits::default(),
                ),
                received_at: IncomingRequestReceivedAtStore::in_memory(),
                latest_payload: IncomingRequestLatestPayloadStore::in_memory(),
            },
        }
    }
}

/// The `ServerMonitorIngest` and `IncomingRequestIngest` routes backed by
/// PostgreSQL `Monitor` rows, `AppCache` edge cache & wrong-secret rate
/// limiting, `IncomingRequestPendingStore` + `IncomingRequestReceivedAtStore`
/// coalescing & arrival tracking (#14207), and `PgJobEnqueuer`.
pub fn monitor_ingest_router(context: &Context<'_>) -> Router {
    let mut warnings = Vec::new();
    let coalesce_enabled = incoming_request_ingest_coalesce_enabled(context.env, &mut warnings);
    let pending_limits = pending_request_limits_from_env(context.env, &mut warnings);
    log_setting_warnings(&warnings);

    let stores = context
        .incoming_request_stores
        .cloned()
        .unwrap_or_else(|| IncomingRequestStores::for_datastores(context.datastores));
    let db_config = context.database.config();
    let key_secrets = MonitorKeySecrets::new(
        db_config.encryption_secret,
        db_config.previous_encryption_secret,
    );
    let state = MonitorIngestState::on_postgres(
        context.datastores.postgres.clone(),
        key_secrets,
        Some(context.datastores.app_cache()),
        context.signing_key.active_key(),
        ClientIpResolver::from_env(context.env),
    )
    .with_pending_store(stores.pending, coalesce_enabled, pending_limits)
    .with_received_at_store(stores.received_at);
    monitor_ingest::router(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::LocalCacheBackend;
    #[cfg(target_os = "linux")]
    use ou_db_ch::DEFAULT_WAL_MAX_TOTAL_BYTES;
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use ou_ingest::replay_valkey::is_session_erased;
    use ou_security::event_normalizer::SecurityEventFormat;
    use ou_telemetry_jobs::rum::tombstone::{
        erased_sessions_key, write_erasure_tombstones_with_cache,
    };
    #[cfg(target_os = "linux")]
    use ou_testkit::CapturedLog;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const FIXTURE_NOW: i64 = 1_780_315_200;
    const FIXTURE_AUD: &str = "oucs_11111111-1111-4111-8111-111111111111_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const FIXTURE_EMAIL: &str = "pubsub-push@my-gcp-project.iam.gserviceaccount.com";
    const FIXTURE_JWK1_N: &str = "vtFnnqDnFIpTcEzE9rMkB779XJ29_SmS4xMV5EwflgDtHlWwbdZnkcnTTEoeB4wRE3U3Uvga0q7APjMqCg3vgG9HwCxnYVQHW1OsUhlvwTkQiPdFgRUjm1kxap_WJvHfVXTmzM2Hnkft4Da_DCGKBAJYGonW8u5XCKPDYefupSI0bo8PKK-LnAw9KHMEvDYZ0D4A-HwyDalFJh2I_smwCQRAAJPL8-mtKlsqBea0L_ybP_TVNt1DNO6vN0pBh9WYS1_-wxFag6XjBkoUge1BXjSA5zQWVy9C2JRzHz5q2uGR3zB-6euxHom-c1dgW_Xfa2bBrgGq0CMhWy7gtqUg3Q";
    const FIXTURE_JWK2_N: &str = "nxiuJ5L-QWXf6rbNKCXeUIggJ5Jdj-wh_yQ1IPy6HfFZKWTMv5vff_2Rmf3nadxA4DvvFifQ0Hcw9nq-4t_JadCATZFfKZK2I2XFIXog4PKuaE0vPy3awuAGkH0xD5AZT3OSsvaaup4ZkReR4D4n1PvffAQwT3m7NvmvUb4R9a4VmM4-ZpBf-PGlLyVYTUwK5ZboqsGy_wLsYb3J7ldypfPnP7oWpn47JpWoQTgL9u_AVSFzLlo7i-pvrCixGJicKV_duh-G_TrSXasqUSk7TisGUjh9NiUTiFKE95MA3QLaBc2wVH4OcgEKACeYoYA00GCKe03rrftgA3Yspkkpvw";
    const VALID_K1: &str = "eyJhbGciOiJSUzI1NiIsImtpZCI6Imdvb2dsZS1raWQtMSIsInR5cCI6IkpXVCJ9.eyJpc3MiOiJodHRwczovL2FjY291bnRzLmdvb2dsZS5jb20iLCJhdWQiOiJvdWNzXzExMTExMTExLTExMTEtNDExMS04MTExLTExMTExMTExMTExMV9hYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhIiwiZW1haWwiOiJwdWJzdWItcHVzaEBteS1nY3AtcHJvamVjdC5pYW0uZ3NlcnZpY2VhY2NvdW50LmNvbSIsImVtYWlsX3ZlcmlmaWVkIjp0cnVlLCJzdWIiOiIxMjM0NTY3ODkwIiwiaWF0IjoxNzgwMzE1MTcwLCJleHAiOjE3ODAzMTg3NzB9.lDDzEh4QPqCPZgfuTqxlJ_h4eqoSAiAFOEAKRjqfZ-dplLSCvFP7rFzHOaaKiVY_Bsc3s6KttrHtY0i5lFc3msGCY5nn-xkDiz4gH-YbrvDzDViHgp9Zpt4naM_snlb2TzwuBRCqXX-_E68QJAEHySt4gWe1lEXSHP4BleEFV80qgBgD490Hc8HaFh0r-5FI95TTmy0JOblIyVSd0nteSDQ8NrOJQs3jxW_F8Dd8FWtuRPhCOR6Wh1sp4Dy9F2YkeJyY-xeZWd-JIWJaew6t3KbP_UNL4fD_dJClIIQh4cSSHCsjxTvl9OJO2Ysya1tjb5480lsLXjJCxOz_wYlK1A";
    const VALID_K2: &str = "eyJhbGciOiJSUzI1NiIsImtpZCI6Imdvb2dsZS1raWQtMiIsInR5cCI6IkpXVCJ9.eyJpc3MiOiJhY2NvdW50cy5nb29nbGUuY29tIiwiYXVkIjoib3Vjc18xMTExMTExMS0xMTExLTQxMTEtODExMS0xMTExMTExMTExMTFfYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYSIsImVtYWlsIjoicHVic3ViLXB1c2hAbXktZ2NwLXByb2plY3QuaWFtLmdzZXJ2aWNlYWNjb3VudC5jb20iLCJlbWFpbF92ZXJpZmllZCI6dHJ1ZSwic3ViIjoiMTIzNDU2Nzg5MCIsImlhdCI6MTc4MDMxNTE3MCwiZXhwIjoxNzgwMzE4NzcwfQ.hk3wcLs1BSQEIL8p24Eh8T_mCL756pJPffavPB9i9xX9zfyILwrFiH3eEI0YdXWXX7MTmPdsxzKbt9aFJhVQfZm56EmY3IYCh_O088MlMDynfPKt4WzpqU4R9oyk20YyvK1UR52UmXNP-nQzgPEa7w04mM6D3R2uXmdkCcdd8ngVbalRd9rPZ8Kg57aBEfDaeOD4Fhw5eps7SIFmaNBgcn892G42bx1fZnZD_Wm_cTozSvqHqsv6m8A6rgIdmsvq954hDIV1a_Tb9lddRlt1CZ9QPFGqA5tlgznA9hYP7MkpZ3iKiNkkDcek6nBAUcWA-Pjn2H2YpGQSMOt9IYByhw";
    const EXPIRED_K1: &str = "eyJhbGciOiJSUzI1NiIsImtpZCI6Imdvb2dsZS1raWQtMSIsInR5cCI6IkpXVCJ9.eyJpc3MiOiJodHRwczovL2FjY291bnRzLmdvb2dsZS5jb20iLCJhdWQiOiJvdWNzXzExMTExMTExLTExMTEtNDExMS04MTExLTExMTExMTExMTExMV9hYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhIiwiZW1haWwiOiJwdWJzdWItcHVzaEBteS1nY3AtcHJvamVjdC5pYW0uZ3NlcnZpY2VhY2NvdW50LmNvbSIsImVtYWlsX3ZlcmlmaWVkIjp0cnVlLCJzdWIiOiIxMjM0NTY3ODkwIiwiaWF0IjoxNzgwMzExNTAwLCJleHAiOjE3ODAzMTUxMDB9.gsuQao6oSqfy8kna_sc3b3FE_MaAqQJdb9D7FpIFdTqjz3JrLB49bQWcb4ZC-qIKU1wF9I-ydL0SNcS7cs3NcJY_RU-BGolpSTtYdWVHaeh-o8t4GIlW01kRj1IdJ7DeAzi8fSY3VNQj5OPn74ry18J_-lLqzvacW_3j0uPvIflO80muPpyUAeCykEQ-wocYBvo3FOQmAuqytm4KuTsxKKGHt8i7rFe4TS2WKiHZWi53lHhyS66hMnWiQAvA2_TfOaf2Eic6R7YFsxPYOEfU0L2Ab9u5EJnzT3Lir0VKGE1GAS5x5N5aQqrdt3JEZpC0FB9nnnS0XDLW7yC3bAsZIg";
    const FUTURE_IAT_K1: &str = "eyJhbGciOiJSUzI1NiIsImtpZCI6Imdvb2dsZS1raWQtMSIsInR5cCI6IkpXVCJ9.eyJpc3MiOiJodHRwczovL2FjY291bnRzLmdvb2dsZS5jb20iLCJhdWQiOiJvdWNzXzExMTExMTExLTExMTEtNDExMS04MTExLTExMTExMTExMTExMV9hYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhIiwiZW1haWwiOiJwdWJzdWItcHVzaEBteS1nY3AtcHJvamVjdC5pYW0uZ3NlcnZpY2VhY2NvdW50LmNvbSIsImVtYWlsX3ZlcmlmaWVkIjp0cnVlLCJzdWIiOiIxMjM0NTY3ODkwIiwiaWF0IjoxNzgwMzE1MzIwLCJleHAiOjE3ODAzMTg5MjB9.HgDyKfEob0j17TkrRvHw1g6mXxMuTDBx1IiqNMhgqBNOzfqsNHyZ0ifZpuWg1wYGivy3fLD3xq4YGYV7pwA-bPCZIRvkDcTzfM4kI8WWkW_NVcUTOEAZabqWiwoDga42WmHatCoQ36myLqkxziXd-4qmpRGnCmGNp9aOtn9Lh3KtLwMdCV3muNNQq8oosZ73kgXxFBCwUTcanZlwuFsp8QY-vPjn26oOtOI0JHbVHnwrzODBKmrDTD_WeECfkNjPvj52FB80nx3bdXfqUT68n-_Fu-M9eYAIvo9K5LX2_hTPup6R__gA5YldaSt0PUGDsf6szHF9b0xkB0IwONEjqg";
    const TOO_LONG_LIFETIME_K1: &str = "eyJhbGciOiJSUzI1NiIsImtpZCI6Imdvb2dsZS1raWQtMSIsInR5cCI6IkpXVCJ9.eyJpc3MiOiJodHRwczovL2FjY291bnRzLmdvb2dsZS5jb20iLCJhdWQiOiJvdWNzXzExMTExMTExLTExMTEtNDExMS04MTExLTExMTExMTExMTExMV9hYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhIiwiZW1haWwiOiJwdWJzdWItcHVzaEBteS1nY3AtcHJvamVjdC5pYW0uZ3NlcnZpY2VhY2NvdW50LmNvbSIsImVtYWlsX3ZlcmlmaWVkIjp0cnVlLCJzdWIiOiIxMjM0NTY3ODkwIiwiaWF0IjoxNzgwMzE1MTkwLCJleHAiOjE3ODAzMjI1MDB9.FJsBzV-5r6616b0VhdFn03STI6iki1OqVi6GYzJtIULrjxErXFV7k4-TxaoNNTlEH0LvW82EJmOnQRR5fC3ruTgchD8y_cKpspsn745gh5tOjVS7mdfnREbC0TsS3w8hncex70ne8SlktxfL03o1CMJIiMlP-LfasVbUbWHfyiSH9VLN1yIsOEup5JGmfVl7aFQFVGCGHXejN-ipeeubhxf6wqob9FT3pWgi3DRT1J2XvBLPzslWViuS3FeRa8j8CPrsrftvAiwNnI1HRO5TSLDW1oofjSdoOG2AZa1R4WqJSwrcEpyvZT_fa1uUAWdyGGT6djoKz9ClOD1J0oF34w";
    const UNVERIFIED_EMAIL_K1: &str = "eyJhbGciOiJSUzI1NiIsImtpZCI6Imdvb2dsZS1raWQtMSIsInR5cCI6IkpXVCJ9.eyJpc3MiOiJodHRwczovL2FjY291bnRzLmdvb2dsZS5jb20iLCJhdWQiOiJvdWNzXzExMTExMTExLTExMTEtNDExMS04MTExLTExMTExMTExMTExMV9hYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhIiwiZW1haWwiOiJwdWJzdWItcHVzaEBteS1nY3AtcHJvamVjdC5pYW0uZ3NlcnZpY2VhY2NvdW50LmNvbSIsImVtYWlsX3ZlcmlmaWVkIjpmYWxzZSwic3ViIjoiMTIzNDU2Nzg5MCIsImlhdCI6MTc4MDMxNTE3MCwiZXhwIjoxNzgwMzE4NzcwfQ.ZRdafl2t8B2QA2GLFMXHeiZdL6icE9RThxUPuFaS8LovUnSsZeBW7DerWyC5Leyc0ImnC9AczO4ocGlN6kZbqA_tKQGi5yverph6PT_rfYu-gcYNrEtGORluOAXOZ8yLtqhVVBD3IJ1ZU_XxR8WY4gvoaBdnENG8XfYdIVDVowJS2Nc-10tgAheAS7dwTIhCMulgXntmJPYWfKYPEzRX9SBzS6cj_i8DCCr3ACVRdNwz7w7QWpP97VwAUvjDRIx-82CjZAUI9lmGQRNGlAJS3tJ1tpYYv5yUSO4iYiaM5yWQvOWex-k7trgS4zd3OQ4kLZsgZwdt-7wTiM8JKgIT-g";
    const WRONG_ISSUER_K1: &str = "eyJhbGciOiJSUzI1NiIsImtpZCI6Imdvb2dsZS1raWQtMSIsInR5cCI6IkpXVCJ9.eyJpc3MiOiJodHRwczovL2V2aWwuZXhhbXBsZS5jb20iLCJhdWQiOiJvdWNzXzExMTExMTExLTExMTEtNDExMS04MTExLTExMTExMTExMTExMV9hYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhIiwiZW1haWwiOiJwdWJzdWItcHVzaEBteS1nY3AtcHJvamVjdC5pYW0uZ3NlcnZpY2VhY2NvdW50LmNvbSIsImVtYWlsX3ZlcmlmaWVkIjp0cnVlLCJzdWIiOiIxMjM0NTY3ODkwIiwiaWF0IjoxNzgwMzE1MTcwLCJleHAiOjE3ODAzMTg3NzB9.C4V0pulfxwvlsr08kFM-MdzKtGQHsszZKaU19iqIe1bK7Ilb4RPzJD6GCpCJsDq8-_KOpVZwBNdNC2A-GAC6MSUgYJUX_Dk_Xsoj-Kr22V5DSxmf2XVMyWEi0ooM8R7rkFBrbLcvI9_6WDmlyAvJoYRPpErq7u5hstk-6nrVLKgMNk7dl8NI2zyM4uwE3-aZ64HStZK-p5JuvDAn4PIDGh5SvmR7XYrVXNTJHBIb4lFzCyacx1RpxG6jrerNau_g1_XMr0eTuUU9v0yGD967Q2mfGYr7oXqMvjsu_mjTWlr-O-26DjCuPc-aDG7CvMtBD9Ww-KF41CXieCZwmkdYFg";
    const UNKNOWN_KID: &str = "eyJhbGciOiJSUzI1NiIsImtpZCI6Imdvb2dsZS1raWQtdW5rbm93biIsInR5cCI6IkpXVCJ9.eyJpc3MiOiJodHRwczovL2FjY291bnRzLmdvb2dsZS5jb20iLCJhdWQiOiJvdWNzXzExMTExMTExLTExMTEtNDExMS04MTExLTExMTExMTExMTExMV9hYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhIiwiZW1haWwiOiJwdWJzdWItcHVzaEBteS1nY3AtcHJvamVjdC5pYW0uZ3NlcnZpY2VhY2NvdW50LmNvbSIsImVtYWlsX3ZlcmlmaWVkIjp0cnVlLCJzdWIiOiIxMjM0NTY3ODkwIiwiaWF0IjoxNzgwMzE1MTcwLCJleHAiOjE3ODAzMTg3NzB9.EilVRdka7gCthZBisgVgpzL_Fxr95QtGHDrm4l1p-DdtP26vz6YWu1PwGfb-OTpnHBtxBJ5jd3wg3OgLXy6nOnpnIqZasnyyAfWt-ldvznyvDWM0nH9CNu4QJRg670wWBlcJK2V9Z-r1nD9xd0qth3C9ge3HOnfRWC6Y2euCxSMsxAGqrOd73ozo_YRC10-REMeE4J_MdFTsLJJU1Wh10vx1toaGMpIGC5dzuTP4yvzV9Xx9LhUYeL7ThJUt8uXrReSDCtQVmEhwglwbzFWWGg9XHgi9Y4wYkvgTZBwLnUGnralREyA8P6YL1Ee5zAtKw-V8E1sZ98b_WCmQkAcpDw";
    const ALG_NONE: &str = "eyJhbGciOiJub25lIiwia2lkIjoiZ29vZ2xlLWtpZC0xIn0.eyJpc3MiOiJodHRwczovL2FjY291bnRzLmdvb2dsZS5jb20iLCJhdWQiOiJvdWNzXzExMTExMTExLTExMTEtNDExMS04MTExLTExMTExMTExMTExMV9hYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhIiwiZW1haWwiOiJwdWJzdWItcHVzaEBteS1nY3AtcHJvamVjdC5pYW0uZ3NlcnZpY2VhY2NvdW50LmNvbSIsImVtYWlsX3ZlcmlmaWVkIjp0cnVlLCJzdWIiOiIxMjM0NTY3ODkwIiwiaWF0IjoxNzgwMzE1MTcwLCJleHAiOjE3ODAzMTg3NzB9.abc";
    const ALG_HS256: &str = "eyJhbGciOiJIUzI1NiIsImtpZCI6Imdvb2dsZS1raWQtMSJ9.eyJpc3MiOiJodHRwczovL2FjY291bnRzLmdvb2dsZS5jb20iLCJhdWQiOiJvdWNzXzExMTExMTExLTExMTEtNDExMS04MTExLTExMTExMTExMTExMV9hYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhIiwiZW1haWwiOiJwdWJzdWItcHVzaEBteS1nY3AtcHJvamVjdC5pYW0uZ3NlcnZpY2VhY2NvdW50LmNvbSIsImVtYWlsX3ZlcmlmaWVkIjp0cnVlLCJzdWIiOiIxMjM0NTY3ODkwIiwiaWF0IjoxNzgwMzE1MTcwLCJleHAiOjE3ODAzMTg3NzB9.abc";

    /// Nobody can make a directory in /proc, as nobody can in a read-only file system.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_log_whose_directory_cannot_be_written_is_kept_in_memory(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let volume = tempfile::tempdir()?;
        let memory = tempfile::tempdir()?;
        let log = CapturedLog::default();
        let _listening = log.listen();

        // One it can write to keeps the log, with nothing left of the try.
        let mut wal = WalConfig::new(volume.path().join("telemetry-wal"));
        keep_in_memory_if_unwritable(&mut wal, memory.path())?;
        assert_eq!(wal.dir, volume.path().join("telemetry-wal"));
        assert_eq!(wal.max_total_bytes, DEFAULT_WAL_MAX_TOTAL_BYTES);
        assert_eq!(std::fs::read_dir(&wal.dir)?.count(), 0);
        assert!(log.lines().is_empty());

        let mut wal = WalConfig::new("/proc/telemetry-wal");
        keep_in_memory_if_unwritable(&mut wal, memory.path())?;
        assert_eq!(wal.dir, memory.path().join("telemetry-wal"));
        assert_eq!(
            (
                wal.max_total_bytes,
                wal.max_segment_bytes,
                wal.max_dead_letter_bytes
            ),
            (
                MEMORY_WAL_MAX_BYTES,
                MEMORY_WAL_MAX_SEGMENT_BYTES,
                MEMORY_WAL_MAX_DEAD_LETTER_BYTES
            )
        );
        assert_eq!(
            log.lines(),
            ["WARN OneUptime cannot write to /proc/telemetry-wal (No such file or directory (os error 2)), where it keeps telemetry until ClickHouse has stored it. It keeps up to 24 MiB of it in memory instead, and loses that when it stops before ClickHouse has it. Mount a volume its user can write to there, or name another directory in TELEMETRY_WAL_DIR."]
        );

        // With no memory to keep it in either, the server says what it needs.
        let mut wal = WalConfig::new("/proc/telemetry-wal");
        let refused = keep_in_memory_if_unwritable(&mut wal, Path::new("/proc"));
        assert!(
            refused.is_err_and(|error| error.contains("/proc/telemetry-wal")
                && error.ends_with("or name another directory in TELEMETRY_WAL_DIR"))
        );
        Ok(())
    }

    #[derive(Debug)]
    struct MockJwksFetcher {
        calls: AtomicUsize,
        next: Mutex<Result<GoogleJwksFetchResponse, String>>,
    }

    impl MockJwksFetcher {
        fn ok_keys(keys: Vec<Value>, cache_control: Option<&str>) -> Arc<Self> {
            let body = serde_json::to_vec(&json!({ "keys": keys })).unwrap_or_default();
            Arc::new(Self {
                calls: AtomicUsize::new(0),
                next: Mutex::new(Ok(GoogleJwksFetchResponse {
                    status: 200,
                    body,
                    cache_control: cache_control.map(ToString::to_string),
                })),
            })
        }

        fn set_ok_keys(&self, keys: Vec<Value>, cache_control: Option<&str>) {
            let body = serde_json::to_vec(&json!({ "keys": keys })).unwrap_or_default();
            *self.next.lock() = Ok(GoogleJwksFetchResponse {
                status: 200,
                body,
                cache_control: cache_control.map(ToString::to_string),
            });
        }

        fn set_failure(&self, err: &str) {
            *self.next.lock() = Err(err.to_string());
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl GoogleJwksFetcher for MockJwksFetcher {
        async fn fetch(&self) -> Result<GoogleJwksFetchResponse, String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.next.lock().clone()
        }
    }

    fn jwk1() -> Value {
        json!({
            "kty": "RSA",
            "kid": "google-kid-1",
            "use": "sig",
            "alg": "RS256",
            "n": FIXTURE_JWK1_N,
            "e": "AQAB"
        })
    }

    fn jwk2() -> Value {
        json!({
            "kty": "RSA",
            "kid": "google-kid-2",
            "use": "sig",
            "alg": "RS256",
            "n": FIXTURE_JWK2_N,
            "e": "AQAB"
        })
    }

    fn ts(secs: i64) -> DateTime<Utc> {
        DateTime::<Utc>::from_timestamp(secs, 0).unwrap_or_else(Utc::now)
    }

    #[test]
    fn read_max_age_seconds_parses_standard_directives() {
        assert_eq!(
            read_max_age_seconds(Some("public, max-age=19242, must-revalidate")),
            Some(19242)
        );
        assert_eq!(read_max_age_seconds(Some("MAX-AGE = 600")), Some(600));
        assert_eq!(read_max_age_seconds(Some("no-store")), None);
        assert_eq!(read_max_age_seconds(None), None);
    }

    #[tokio::test]
    async fn google_jwks_verifier_validates_rs256_rotates_caches_and_fails_closed() {
        crate::test_logged();
        let now_cell = Arc::new(Mutex::new(ts(FIXTURE_NOW)));
        let clock_ref = Arc::clone(&now_cell);
        let fetcher = MockJwksFetcher::ok_keys(vec![jwk1()], Some("public, max-age=600"));
        let verifier = GoogleJwksOidcVerifier::with_fetcher_and_clock(
            Arc::clone(&fetcher) as Arc<dyn GoogleJwksFetcher>,
            Arc::new(move || *clock_ref.lock()),
            GOOGLE_OIDC_MAX_REMEMBERED_TOKENS,
        );

        // 1. Valid RS256 token signed by google-kid-1 verifies and caches the token.
        let claims = verifier.verify_for_stream(VALID_K1).await;
        assert_eq!(
            claims,
            Ok(OidcClaims {
                audience: FIXTURE_AUD.to_string(),
                email: FIXTURE_EMAIL.to_string(),
            })
        );
        assert_eq!(fetcher.calls(), 1);

        // Second call hits verified-token cache without touching fetcher.
        assert_eq!(verifier.verify_for_stream(VALID_K1).await, claims);
        assert_eq!(fetcher.calls(), 1);

        // 2. Tampered signature, alg=none, alg=HS256, expired, future iat, >2h lifetime,
        //    unverified email, and wrong issuer are all refused as Invalid (401).
        let tampered = format!("{}X", &VALID_K1[..VALID_K1.len().saturating_sub(1)]);
        for bad in [
            tampered.as_str(),
            ALG_NONE,
            ALG_HS256,
            EXPIRED_K1,
            FUTURE_IAT_K1,
            TOO_LONG_LIFETIME_K1,
            UNVERIFIED_EMAIL_K1,
            WRONG_ISSUER_K1,
            "not.a.jwt",
        ] {
            let res = verifier.verify_for_stream(bad).await;
            assert!(
                matches!(res, Err(OidcVerifyError::Invalid(_))),
                "expected Invalid for token, got {res:?}"
            );
        }

        // 3. Key rotation: google-kid-2 arrives within 60s -> throttled (no refresh yet).
        fetcher.set_ok_keys(vec![jwk1(), jwk2()], Some("public, max-age=600"));
        let res = verifier.verify_for_stream(VALID_K2).await;
        assert!(matches!(res, Err(OidcVerifyError::Invalid(_))));
        assert_eq!(fetcher.calls(), 1);

        // Advance 61s -> miss refresh triggers once and verifies google-kid-2 ("accounts.google.com").
        *now_cell.lock() = ts(FIXTURE_NOW + 61);
        let claims_k2 = verifier.verify_for_stream(VALID_K2).await;
        assert_eq!(
            claims_k2,
            Ok(OidcClaims {
                audience: FIXTURE_AUD.to_string(),
                email: FIXTURE_EMAIL.to_string(),
            })
        );
        assert_eq!(fetcher.calls(), 2);

        // Unknown kid immediately afterwards is throttled (does not hammer Google).
        assert!(matches!(
            verifier.verify_for_stream(UNKNOWN_KID).await,
            Err(OidcVerifyError::Invalid(_))
        ));
        assert_eq!(fetcher.calls(), 2);

        // 4. Outage with NO cached keys -> fail closed with Unavailable (503) + 10s backoff.
        let cold_fetcher = MockJwksFetcher::ok_keys(vec![], None);
        cold_fetcher.set_failure("network timeout");
        let cold_clock = Arc::new(Mutex::new(ts(FIXTURE_NOW)));
        let cold_clock_ref = Arc::clone(&cold_clock);
        let cold_verifier = GoogleJwksOidcVerifier::with_fetcher_and_clock(
            Arc::clone(&cold_fetcher) as Arc<dyn GoogleJwksFetcher>,
            Arc::new(move || *cold_clock_ref.lock()),
            16,
        );
        assert!(matches!(
            cold_verifier.verify_for_stream(VALID_K1).await,
            Err(OidcVerifyError::Unavailable(_))
        ));
        assert_eq!(cold_fetcher.calls(), 1);
        // Within 10s backoff -> refused immediately without calling fetcher again.
        *cold_clock.lock() = ts(FIXTURE_NOW + 5);
        assert!(matches!(
            cold_verifier.verify_for_stream(VALID_K1).await,
            Err(OidcVerifyError::Unavailable(_))
        ));
        assert_eq!(cold_fetcher.calls(), 1);
        // After 10s backoff -> fetcher recovers and token verifies.
        cold_fetcher.set_ok_keys(vec![jwk1()], Some("max-age=60"));
        *cold_clock.lock() = ts(FIXTURE_NOW + 11);
        assert!(cold_verifier.verify_for_stream(VALID_K1).await.is_ok());
        assert_eq!(cold_fetcher.calls(), 2);

        // 5. Non-200 status, malformed JSON, missing "keys", and empty/non-RSA keys fail closed
        for resp in [
            GoogleJwksFetchResponse {
                status: 502,
                body: b"{}".to_vec(),
                cache_control: None,
            },
            GoogleJwksFetchResponse {
                status: 200,
                body: b"not-json".to_vec(),
                cache_control: None,
            },
            GoogleJwksFetchResponse {
                status: 200,
                body: b"{}".to_vec(),
                cache_control: None,
            },
            GoogleJwksFetchResponse {
                status: 200,
                body: serde_json::to_vec(&json!({
                    "keys": [
                        { "kty": "EC", "kid": "ec-1", "alg": "ES256" },
                        { "kty": "RSA", "kid": "", "alg": "RS256" }
                    ]
                }))
                .unwrap_or_default(),
                cache_control: None,
            },
        ] {
            let f = Arc::new(MockJwksFetcher {
                calls: AtomicUsize::new(0),
                next: Mutex::new(Ok(resp)),
            });
            let v =
                GoogleJwksOidcVerifier::with_fetcher_and_clock(f, Arc::new(|| ts(FIXTURE_NOW)), 1);
            assert!(format!("{v:?}").contains("GoogleJwksOidcVerifier"));
            assert!(v.verify(VALID_K1).await.is_err());
        }

        // 6. VerifiedOidcTokenCache eviction when max_entries = 1
        let evict_fetcher = MockJwksFetcher::ok_keys(vec![jwk1(), jwk2()], Some("max-age=600"));
        let evict_verifier = GoogleJwksOidcVerifier::with_fetcher_and_clock(
            evict_fetcher,
            Arc::new(|| ts(FIXTURE_NOW)),
            1,
        );
        assert!(evict_verifier.verify_for_stream(VALID_K1).await.is_ok());
        assert!(evict_verifier.verify_for_stream(VALID_K2).await.is_ok());
        // Cache expired entry cleanup
        assert!(evict_verifier
            .verify_at(VALID_K2, ts(FIXTURE_NOW + 10_000))
            .await
            .is_err());
    }

    #[tokio::test]
    async fn cache_replay_valkey_and_handoff_cover_single_node_and_retry_paths(
    ) -> Result<(), Box<dyn std::error::Error>> {
        crate::test_logged();
        let local = Arc::new(AppCache::Local(Arc::new(ou_cache::LocalCacheBackend::new(
            64,
        ))));
        let rv = CacheReplayValkey {
            cache: local,
            charging: tokio::sync::Mutex::new(()),
        };
        assert_eq!(rv.get("k1").await?, None);
        assert!(rv.set_if_absent("k1", "v1", 60).await?);
        assert!(!rv.set_if_absent("k1", "v2", 60).await?);
        assert_eq!(rv.get("k1").await?.as_deref(), Some("v1"));
        assert_eq!(rv.delete("k1").await?, 1);
        assert_eq!(rv.delete("k1").await?, 0);
        assert!(!rv.is_member("erased", "s1").await?);
        assert_eq!(rv.increment("cnt", 5, 60).await?, 5);
        assert_eq!(rv.increment("cnt", 3, 60).await?, 8);
        assert!(rv.increment("cnt", -1, 60).await.is_err());
        let added = rv
            .add_members("set1", &["a".into(), "b".into(), "a".into()], 60)
            .await?;
        assert_eq!(added, vec![true, true, false]);
        let charged = rv
            .charge(&[
                ReplayCounter {
                    key: "quota-1".into(),
                    amount: 10,
                    most: 100,
                    seconds: 60,
                    is_budget: true,
                },
                ReplayCounter {
                    key: "rate-1".into(),
                    amount: 1,
                    most: 5,
                    seconds: 60,
                    is_budget: false,
                },
            ])
            .await?;
        assert_eq!(charged, None);
        // Exceeding the second counter rolls back the budget charged on the first counter.
        let refused = rv
            .charge(&[
                ReplayCounter {
                    key: "quota-1".into(),
                    amount: 20,
                    most: 100,
                    seconds: 60,
                    is_budget: true,
                },
                ReplayCounter {
                    key: "rate-1".into(),
                    amount: 10,
                    most: 5,
                    seconds: 60,
                    is_budget: false,
                },
            ])
            .await?;
        assert_eq!(refused, Some(1));

        // HandOffToReplicas against a loopback server that accepts on attempt 2
        let attempts = Arc::new(AtomicUsize::new(0));
        let attempts_srv = Arc::clone(&attempts);
        let app = axum::Router::new().route(
            "/telemetry-writer/handoff",
            axum::routing::post(move || {
                let c = Arc::clone(&attempts_srv);
                async move {
                    if c.fetch_add(1, Ordering::SeqCst) == 0 {
                        axum::http::StatusCode::SERVICE_UNAVAILABLE
                    } else {
                        axum::http::StatusCode::OK
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let mut h_warnings = Vec::new();
        let handoff_url = format!("http://{addr}");
        let settings = TelemetryWriterSettings::handoff_from_env(
            &EnvSource::from_pairs([("TELEMETRY_WAL_HANDOFF_URL", handoff_url.as_str())]),
            &mut h_warnings,
        )
        .ok_or("expected handoff settings")?;
        let handoff = HandOffToReplicas(TelemetryWriterClient::new(settings, "cluster-key")?);
        let record = WalRecord {
            table: "LogItemV3".into(),
            payload: b"{}".to_vec(),
        };
        handoff.hand_off(&record, "pod-a").await?;
        assert_eq!(attempts.load(Ordering::SeqCst), 2);

        // HandOffToReplicas failing all 3 attempts surfaces ClickHouseError cleanly
        let bad_settings = TelemetryWriterSettings::handoff_from_env(
            &EnvSource::from_pairs([("TELEMETRY_WAL_HANDOFF_URL", "http://127.0.0.1:1")]),
            &mut h_warnings,
        )
        .ok_or("expected unreachable handoff settings")?;
        let failing_handoff =
            HandOffToReplicas(TelemetryWriterClient::new(bad_settings, "cluster-key")?);
        assert!(failing_handoff.hand_off(&record, "pod-a").await.is_err());

        // TelemetryWriterLimits from_env with invalid override logs warning & falls back
        let mut warnings = Vec::new();
        let limits = TelemetryWriterLimits::from_env(
            &EnvSource::from_pairs([("TELEMETRY_WRITER_MAX_INFLIGHT_REQUESTS", "0")]),
            &mut warnings,
        );
        assert!(!warnings.is_empty());
        assert!(limits.max_inflight_requests >= 1);
        log_setting_warnings(&warnings);

        // LostToTheLedger & RealtimeWalFlushObserver
        let dead_pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(50))
            .connect_lazy("postgres://127.0.0.1:1/unused")?;
        let loss = LostToTheLedger(IngestLossLedger::new(dead_pool));
        loss.record_storage_refused(Utc::now(), 2);

        let local_pubsub: Arc<dyn ou_cache::PubSubBackend> =
            Arc::new(ou_cache::LocalCacheBackend::new(16));
        let bus = ou_realtime::RealtimeBus::with_pubsub(local_pubsub);
        let emitter = Arc::new(RealtimeModelEventEmitter::new(&bus));
        let observer = RealtimeWalFlushObserver(emitter);
        observer.on_flushed(
            "ExceptionItemV3",
            br#"{"_id":"e1","projectId":"00000000-0000-0000-0000-000000000001"}"#,
        );

        // GoogleJwksOidcVerifier::record_fetch_failure extends expiry when keys are already warm
        let now = Utc::now();
        let fetcher = MockJwksFetcher::ok_keys(Vec::new(), None);
        fetcher.set_failure("network down");
        let fail_verifier = GoogleJwksOidcVerifier::with_fetcher_and_clock(
            fetcher as Arc<dyn GoogleJwksFetcher>,
            Arc::new(move || now),
            16,
        );
        // Empty keys -> returns false
        assert!(!fail_verifier.record_fetch_failure(now, "down".into()));
        // Populate keys -> returns true and extends keys_expire_at
        fail_verifier.jwks_state.lock().keys.insert(
            "k1".into(),
            Jwk {
                kid: Some("k1".into()),
                kty: "RSA".into(),
                alg: Some("RS256".into()),
                key_use: Some("sig".into()),
                n: Some("AA".into()),
                e: Some("AQAB".into()),
                crv: None,
                x: None,
                y: None,
            },
        );
        assert!(fail_verifier.record_fetch_failure(now, "still down".into()));
        assert!(fail_verifier.jwks_state.lock().keys_expire_at.is_some());

        // VerifiedOidcTokenCache update-existing + eviction when full
        let mut tok_cache = VerifiedOidcTokenCache::new(1);
        let c1 = OidcClaims {
            audience: "aud1".into(),
            email: "a@example.com".into(),
        };
        tok_cache.insert("h1".into(), c1.clone(), 2000.0);
        tok_cache.insert("h1".into(), c1.clone(), 2500.0);
        assert!(tok_cache.get_valid("h1", 2100.0).is_some());
        tok_cache.insert("h2".into(), c1, 2600.0);
        assert!(tok_cache.get_valid("h1", 2100.0).is_none());
        assert!(tok_cache.get_valid("h2", 2100.0).is_some());

        // GoogleJwksOidcVerifier: empty audience rejected even with known kid
        let empty_aud_tok = "eyJhbGciOiJSUzI1NiIsImtpZCI6Imdvb2dsZS1raWQtMSJ9.eyJpc3MiOiJodHRwczovL2FjY291bnRzLmdvb2dsZS5jb20iLCJhdWQiOiIiLCJlbWFpbCI6ImFAZXhhbXBsZS5jb20iLCJlbWFpbF92ZXJpZmllZCI6dHJ1ZSwiaWF0IjoxNzgwMzE1MTcwLCJleHAiOjE3ODAzMTg3NzB9.abc";
        let ok_fetcher = MockJwksFetcher::ok_keys(
            vec![
                json!({ "kid": "google-kid-1", "kty": "RSA", "alg": "RS256", "use": "sig", "n": FIXTURE_JWK1_N, "e": "AQAB" }),
            ],
            Some("public, max-age=600"),
        );
        let v_ok = GoogleJwksOidcVerifier::with_fetcher_and_clock(
            ok_fetcher as Arc<dyn GoogleJwksFetcher>,
            Arc::new(move || DateTime::from_timestamp(FIXTURE_NOW, 0).unwrap_or_else(Utc::now)),
            16,
        );
        assert!(matches!(
            v_ok.verify_at(
                empty_aud_tok,
                DateTime::from_timestamp(FIXTURE_NOW, 0).unwrap_or_else(Utc::now)
            )
            .await,
            Err(OidcVerifyError::Invalid(_))
        ));

        // DataPipelineOwnerRules::first_seen + ConnectionPushedAlerts (unavailable on dead pool + real PG refused)
        let dead_pool_2 = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(25))
            .connect_lazy("postgres://127.0.0.1:1/unused")?;
        let dead_service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(dead_pool_2.clone(), None)),
            PgServiceConfig::default(),
        ));
        let owner_rules = DataPipelineOwnerRules::new(Arc::clone(&dead_service));
        owner_rules
            .first_seen(&Uuid::new_v4().to_string(), &Uuid::new_v4().to_string())
            .await;

        let dead_deps = ExecutorDeps::new(
            dead_pool_2,
            dead_service,
            Arc::new(LocalCacheBackend::new(8)),
        );
        let pushed_dead = ConnectionPushedAlerts::new(SecurityConnections::new(dead_deps));
        let pid = Uuid::new_v4();
        assert!(matches!(
            pushed_dead
                .find_connection(pid, &Uuid::new_v4().to_string())
                .await,
            Err(PushedConnectionRefusal::Unavailable(_))
        ));
        assert!(pushed_dead
            .receive(
                pid,
                &PushedConnection {
                    id: Uuid::new_v4(),
                    format: Some(SecurityEventFormat::Ocsf),
                },
                vec![NormalizedEvent {
                    message: "Alert".to_string(),
                    ..NormalizedEvent::default()
                }],
            )
            .await
            .is_err());

        if let Some((_db, live_pool)) = ou_db_pg::testing::fresh_pool().await? {
            let live_service = Arc::new(PgService::new(
                Arc::new(SqlxPgExecutor::new(live_pool.clone(), None)),
                PgServiceConfig::default(),
            ));
            let live_deps = ExecutorDeps::new(
                live_pool.clone(),
                live_service,
                Arc::new(LocalCacheBackend::new(8)),
            );
            let pushed_live = ConnectionPushedAlerts::new(SecurityConnections::new(live_deps));
            // Missing connection returns Refused (not Unavailable)
            assert!(matches!(
                pushed_live
                    .find_connection(Uuid::new_v4(), &Uuid::new_v4().to_string())
                    .await,
                Err(PushedConnectionRefusal::Refused(_))
            ));
            // Empty event slice against live PG exercises receive path
            let _ = pushed_live
                .receive(
                    Uuid::new_v4(),
                    &PushedConnection {
                        id: Uuid::new_v4(),
                        format: Some(SecurityEventFormat::Ocsf),
                    },
                    Vec::new(),
                )
                .await;
        }
        Ok(())
    }

    /// Without a Valkey, what an erasure took is written in this process's cache, and a chunk of
    /// an erased session that arrives later is known by it: taken in, it would bring part of the
    /// recording back.
    #[tokio::test]
    async fn an_erased_session_stays_erased_on_an_installation_without_a_valkey(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let local = Arc::new(LocalCacheBackend::new(128));
        let replay = CacheReplayValkey {
            cache: Arc::new(AppCache::Local(Arc::clone(&local))),
            charging: tokio::sync::Mutex::new(()),
        };
        let [project, another] = [Uuid::new_v4().to_string(), Uuid::new_v4().to_string()];
        assert!(!is_session_erased(&replay, &project, "session-1").await?);

        let erased = ["session-1".to_string(), "session-2".to_string()];
        write_erasure_tombstones_with_cache(None, Some(local.as_ref()), &project, &erased).await?;
        for (of, session, is_erased) in [
            (&project, "session-1", true),
            (&project, "session-2", true),
            (&project, "session-3", false),
            (&another, "session-1", false),
        ] {
            assert_eq!(
                is_session_erased(&replay, of, session).await?,
                is_erased,
                "{session}"
            );
        }

        // Of a session whose own key the cache let go, the project's list still says it.
        local
            .delete(&format!("{}:session-1", erased_sessions_key(&project)))
            .await?;
        assert!(is_session_erased(&replay, &project, "session-1").await?);
        Ok(())
    }
}

#[cfg(test)]
#[path = "ingest_error_tests.rs"]
mod ingest_error_tests;
