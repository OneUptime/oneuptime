//! The datastores Node's environment names: PostgreSQL (`DATABASE_*`),
//! ClickHouse (`CLICKHOUSE_*`), Valkey (`VALKEY_*`, or Node's `REDIS_*`),
//! and blob storage (`BLOB_STORE_*`).
//!
//! PostgreSQL's pool connects as it is first used, so a server whose
//! database is still starting listens anyway and says so at
//! `/status/ready`; ClickHouse is spoken to over HTTP, one request at a
//! time. Valkey is waited for when configured (`VALKEY_HOST` / `REDIS_HOST`),
//! enabling multi-replica HA mode; when omitted, the server runs in
//! single-node zero-Valkey mode backed by [`LocalCacheBackend`] (in-process
//! moka cache, atomic counters, lease locks, and Tokio broadcast pub/sub).
//! Blob storage defaults to a local directory (`./data/blobs`) and supports
//! S3, GCS, Azure Blob, and in-memory backends.

use std::error::Error as StdError;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ou_blob::{BlobBackendConfig, BlobStore};
use ou_cache::{
    AtomicCacheBackend, AttemptPace, CacheBackend, CacheError, CacheMode, CacheScript,
    DistributedLock, FailedSignInBound, FailedSignInCount, KeptSets, LocalCacheBackend, LockLease,
    LockWhileAwayToo, PacedAttempt, PubSubBackend, PubSubEvent, ScriptAnswer, ServerCache,
    ValkeyCacheBackend, ValkeyTimeouts, ValkeyTls,
};
use ou_config::{
    ClickHouseSettings, ConnectionShares, DatastoreConfig, EnvSource, PostgresSessionSettings,
    PostgresSettings,
};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig, ClickHouseInsertSettings};
use ou_db_pg::copied_values::PgCopiedValues;
use ou_db_pg::kept_values::PgKeptValues;
use ou_db_pg::password_file::{follow_password_file, PasswordFileNews};
use ou_db_pg::seal::Seal;
use ou_db_pg::{PgPoolWaiters, ReadReplicaStats, ReplicaReads};
use ou_http_kit::process_extra_certificates_pem;
use ou_runtime::app_metrics::database::{observe_postgres_pools, DbPoolRole};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions, PgSslMode};
use sqlx::PgPool;
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::cache_copy::CacheCopy;
use crate::kept_keys::{copied_keys_start, KEPT_IN_POSTGRES, KEPT_SEALED};
use crate::AppError;

/// How many connections the app's PostgreSQL pool opens at most when
/// `DATABASE_MAX_OPEN_CONNECTIONS` does not say ([`ou_config::postgres_pool_size`]).
pub const POSTGRES_POOL_SIZE: u32 = 50;

/// How long a ClickHouse request may take.
pub const CLICKHOUSE_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// Default maximum entry capacity of the in-process cache in single-node mode.
pub const LOCAL_CACHE_CAPACITY: u64 = 100_000;

/// What seals the secrets that a server without Valkey writes to PostgreSQL.
fn seal(env: &EnvSource) -> Seal {
    Seal::new(
        env.encryption_secret_or_default(),
        env.previous_encryption_secret(),
    )
}

/// Unified cache, atomic counter, distributed lock, and pub/sub backend active
/// for this process: Valkey in multi-replica HA mode (`VALKEY_HOST` / `REDIS_HOST`),
/// or [`LocalCacheBackend`] in single-node zero-Valkey mode.
///
/// It passes every operation on. One it leaves out would get the trait's own answer, that the
/// backend cannot do it (#17180): `clippy::missing_trait_methods` refuses that.
#[derive(Debug, Clone)]
pub enum AppCache {
    /// Multi-replica HA Valkey.
    Valkey(Arc<ValkeyCacheBackend>),
    /// Single-node in-process cache, locks, and Tokio broadcast pub/sub.
    Local(Arc<LocalCacheBackend>),
}

impl AppCache {
    /// Whether this cache is backed by a multi-replica Valkey server.
    pub fn is_valkey(&self) -> bool {
        matches!(self, Self::Valkey(_))
    }
}

#[deny(clippy::missing_trait_methods)]
#[async_trait]
impl CacheBackend for AppCache {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        match self {
            Self::Valkey(v) => v.get(key).await,
            Self::Local(l) => l.get(key).await,
        }
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
        match self {
            Self::Valkey(v) => v.set(key, value, ttl).await,
            Self::Local(l) => l.set(key, value, ttl).await,
        }
    }

    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        match self {
            Self::Valkey(v) => v.delete(key).await,
            Self::Local(l) => l.delete(key).await,
        }
    }

    async fn keys_starting_with(&self, prefix: &str) -> Result<Vec<String>, CacheError> {
        match self {
            Self::Valkey(v) => v.keys_starting_with(prefix).await,
            Self::Local(l) => l.keys_starting_with(prefix).await,
        }
    }

    async fn get_many(&self, keys: &[String]) -> Result<Vec<Option<String>>, CacheError> {
        match self {
            Self::Local(l) => l.get_many(keys).await,
            Self::Valkey(v) => v.get_many(keys).await,
        }
    }

    async fn run_script(
        &self,
        script: &CacheScript,
        keys: Vec<String>,
        args: Vec<String>,
    ) -> Result<ScriptAnswer, CacheError> {
        match self {
            Self::Local(l) => l.run_script(script, keys, args).await,
            Self::Valkey(v) => v.run_script(script, keys, args).await,
        }
    }

    fn as_valkey(&self) -> Option<&ValkeyCacheBackend> {
        match self {
            Self::Valkey(v) => v.as_valkey(),
            Self::Local(_) => None,
        }
    }

    fn kept_set(&self, key: &str) -> Option<&dyn KeptSets> {
        match self {
            Self::Valkey(v) => v.kept_set(key),
            Self::Local(l) => l.kept_set(key),
        }
    }
}

#[deny(clippy::missing_trait_methods)]
#[async_trait]
impl AtomicCacheBackend for AppCache {
    async fn set_if_absent(
        &self,
        key: &str,
        value: String,
        ttl: Duration,
    ) -> Result<bool, CacheError> {
        match self {
            Self::Valkey(v) => v.set_if_absent(key, value, ttl).await,
            Self::Local(l) => l.set_if_absent(key, value, ttl).await,
        }
    }

    async fn take(&self, key: &str) -> Result<Option<String>, CacheError> {
        match self {
            Self::Valkey(v) => v.take(key).await,
            Self::Local(l) => l.take(key).await,
        }
    }

    async fn delete_if_value(&self, key: &str, expected: &str) -> Result<bool, CacheError> {
        match self {
            Self::Valkey(v) => v.delete_if_value(key, expected).await,
            Self::Local(l) => l.delete_if_value(key, expected).await,
        }
    }

    async fn increment_by_with_expiry(
        &self,
        key: &str,
        delta: u64,
        ttl: Duration,
    ) -> Result<u64, CacheError> {
        match self {
            Self::Valkey(v) => v.increment_by_with_expiry(key, delta, ttl).await,
            Self::Local(l) => l.increment_by_with_expiry(key, delta, ttl).await,
        }
    }

    async fn increment_with_expiry(&self, key: &str, ttl: Duration) -> Result<u64, CacheError> {
        match self {
            Self::Valkey(v) => v.increment_with_expiry(key, ttl).await,
            Self::Local(l) => l.increment_with_expiry(key, ttl).await,
        }
    }

    async fn increment_if_below(
        &self,
        key: &str,
        limit: u64,
        ttl: Duration,
    ) -> Result<Option<u64>, CacheError> {
        match self {
            Self::Valkey(v) => v.increment_if_below(key, limit, ttl).await,
            Self::Local(l) => l.increment_if_below(key, limit, ttl).await,
        }
    }

    async fn increment_if_exists(&self, key: &str) -> Result<Option<u64>, CacheError> {
        match self {
            Self::Valkey(v) => v.increment_if_exists(key).await,
            Self::Local(l) => l.increment_if_exists(key).await,
        }
    }

    async fn set_if_changed(
        &self,
        key: &str,
        value: String,
        ttl: Duration,
    ) -> Result<bool, CacheError> {
        match self {
            Self::Valkey(v) => v.set_if_changed(key, value, ttl).await,
            Self::Local(l) => l.set_if_changed(key, value, ttl).await,
        }
    }

    async fn start_paced_attempt(
        &self,
        key: &str,
        now_ms: i64,
        pace: &AttemptPace,
    ) -> Result<PacedAttempt, CacheError> {
        match self {
            Self::Valkey(v) => v.start_paced_attempt(key, now_ms, pace).await,
            Self::Local(l) => l.start_paced_attempt(key, now_ms, pace).await,
        }
    }

    async fn count_failed_sign_in(
        &self,
        key: &str,
        now_ms: i64,
        bound: &FailedSignInBound,
    ) -> Result<FailedSignInCount, CacheError> {
        match self {
            Self::Valkey(v) => v.count_failed_sign_in(key, now_ms, bound).await,
            Self::Local(l) => l.count_failed_sign_in(key, now_ms, bound).await,
        }
    }
}

#[deny(clippy::missing_trait_methods)]
#[async_trait]
impl DistributedLock for AppCache {
    async fn acquire(&self, key: &str, ttl: Duration) -> Result<Option<LockLease>, CacheError> {
        match self {
            Self::Valkey(v) => v.acquire(key, ttl).await,
            Self::Local(l) => l.acquire(key, ttl).await,
        }
    }

    async fn release(&self, lease: &LockLease) -> Result<bool, CacheError> {
        match self {
            Self::Valkey(v) => v.release(lease).await,
            Self::Local(l) => l.release(lease).await,
        }
    }

    async fn extend(&self, lease: &LockLease, ttl: Duration) -> Result<bool, CacheError> {
        match self {
            Self::Valkey(v) => v.extend(lease, ttl).await,
            Self::Local(l) => l.extend(lease, ttl).await,
        }
    }

    fn supports_extend(&self) -> bool {
        match self {
            Self::Valkey(v) => v.supports_extend(),
            Self::Local(l) => l.supports_extend(),
        }
    }
}

#[deny(clippy::missing_trait_methods)]
#[async_trait]
impl PubSubBackend for AppCache {
    async fn publish(&self, channel: &str, payload: String) -> Result<(), CacheError> {
        match self {
            Self::Valkey(v) => v.publish(channel, payload).await,
            Self::Local(l) => l.publish(channel, payload).await,
        }
    }

    async fn publish_counted(
        &self,
        channel: &str,
        payload: String,
    ) -> Result<Option<u64>, CacheError> {
        match self {
            Self::Valkey(v) => v.publish_counted(channel, payload).await,
            Self::Local(l) => l.publish_counted(channel, payload).await,
        }
    }

    async fn subscribe(&self, channel: &str) -> Result<mpsc::Receiver<String>, CacheError> {
        match self {
            Self::Valkey(v) => v.subscribe(channel).await,
            Self::Local(l) => l.subscribe(channel).await,
        }
    }

    async fn subscribe_events(
        &self,
        channel: &str,
    ) -> Result<mpsc::Receiver<PubSubEvent>, CacheError> {
        match self {
            Self::Valkey(v) => v.subscribe_events(channel).await,
            Self::Local(l) => l.subscribe_events(channel).await,
        }
    }
}

/// Connection metadata used to explain a PostgreSQL TLS certificate
/// verification failure (`#14274`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PostgresTlsInfo {
    /// Host name or IP address OneUptime connects to (`DATABASE_HOST`).
    pub host: String,
    /// Whether `DATABASE_SSL_CA` supplies a custom CA bundle.
    pub has_ca: bool,
    /// Whether certificate verification is enabled (`DATABASE_SSL_REJECT_UNAUTHORIZED=true`).
    pub verify: bool,
}

impl PostgresTlsInfo {
    /// Builds [`PostgresTlsInfo`] from parsed [`PostgresSettings`].
    pub fn from_settings(settings: &PostgresSettings) -> Self {
        let (has_ca, verify) = match &settings.tls {
            Some(tls) => (
                tls.ca_pem
                    .as_deref()
                    .is_some_and(|ca| !ca.trim().is_empty()),
                tls.verify,
            ),
            None => (false, false),
        };
        Self {
            host: settings.host.clone(),
            has_ca,
            verify,
        }
    }
}

/// The datastores a server role's stores are built on.
#[derive(Debug, Clone)]
pub struct Datastores {
    /// Node's PostgreSQL database: the pool connects as it is first used.
    pub postgres: PgPool,
    /// Shared waiter counter for [`Self::postgres`] (`db.client.connection.count{state="pending"}`).
    pub postgres_waiters: PgPoolWaiters,
    /// PostgreSQL TLS settings for explaining certificate verification errors.
    pub postgres_tls: PostgresTlsInfo,
    /// The PostgreSQL read replica the API's reads may go to, when
    /// `DATABASE_READ_REPLICA_HOST` names one (#14692): its pool is the
    /// primary's in size and session settings, and connects as it is first used.
    pub read_replica: Option<ReplicaReads>,
    /// Node's ClickHouse database.
    pub clickhouse: ClickHouseClient,
    /// Valkey, when the environment names one (`VALKEY_HOST` or `REDIS_HOST`);
    /// when `None`, [`Self::local_cache`] backs single-node in-process mode.
    pub cache: Option<Arc<ValkeyCacheBackend>>,
    /// Blob storage (`ou-blob`), built from `BLOB_STORE_*` settings.
    pub blob: BlobStore,
    /// Single-node in-process cache, atomic store, lock, and Tokio broadcast
    /// pub/sub backend used whenever [`Self::cache`] is `None`.
    pub local_cache: Arc<LocalCacheBackend>,
}

impl Datastores {
    /// Opens the datastores `env` names, waiting up to `valkey_wait` for Valkey
    /// when configured, or initializing single-node in-process [`LocalCacheBackend`]
    /// when `VALKEY_HOST` and `REDIS_HOST` are unset.
    pub async fn connect(env: &EnvSource, valkey_wait: Duration) -> Result<Self, AppError> {
        // Tell outbound HTTP client metrics which hosts belong to this OneUptime deployment
        // (`http.client.target = internal` vs `external`, matching Node's `TraceContextPropagation`).
        let mut internal_pairs: Vec<(&str, String)> = Vec::new();
        for key in ou_http_kit::metrics::INTERNAL_URL_ENV_VARS
            .iter()
            .chain(ou_http_kit::metrics::INTERNAL_HOSTNAME_ENV_VARS.iter())
        {
            if let Some(value) = env.get_non_empty(key) {
                internal_pairs.push((*key, value.to_string()));
            }
        }
        ou_http_kit::metrics::configure_internal_hosts_from_pairs(
            internal_pairs.iter().map(|(k, v)| (*k, v.as_str())),
        );

        let mut settings = DatastoreConfig::from_env(env);
        let pool_size =
            ou_config::postgres_pool_size(env, POSTGRES_POOL_SIZE, &mut settings.warnings);
        // What is wrong with a share's setting is said here, once.
        ConnectionShares::from_env(env, pool_size, &mut settings.warnings);
        // The session settings and timings of Node's pool, and how long
        // Valkey may take, when they are set (#14400, #15434).
        let session = PostgresSessionSettings::from_env(env, &mut settings.warnings);
        ou_db_pg::query_timeout::set_default_query_timeout(session.query_timeout());
        let replica = settings.postgres.read_replica(env, &mut settings.warnings);
        let valkey_timeouts = ValkeyTimeouts::from_env(env, &mut settings.warnings);
        for warning in &settings.warnings {
            tracing::warn!(key = %warning.key, "{}", warning.message);
        }
        let postgres_tls = PostgresTlsInfo::from_settings(&settings.postgres);
        let pool_of = |settings: &PostgresSettings| {
            server_pool_options(pool_size, settings, &session)
                .connect_lazy_with(server_postgres_options(settings, &session))
        };
        let postgres = pool_of(&settings.postgres);
        let postgres_waiters = PgPoolWaiters::new();
        let read_replica = replica.map(|replica| {
            tracing::info!(
                host = %replica.host,
                port = replica.port,
                "The API's counts, and the pages of timelines, feeds and logs, are read from PostgreSQL's read replica (DATABASE_READ_REPLICA_HOST) while it keeps up with the primary."
            );
            ReplicaReads::new(pool_of(&replica), Arc::new(ReadReplicaStats::default()))
        });
        let mut pools = vec![postgres.clone()];
        // A replica with a password of its own is not read with the primary's.
        if env
            .get("DATABASE_READ_REPLICA_PASSWORD")
            .is_none_or(str::is_empty)
        {
            pools.extend(read_replica.as_ref().map(|replica| replica.pool().clone()));
        }
        follow_password_file(env, pools, PasswordFileNews::log);
        {
            let primary_pool = postgres.clone();
            let primary_waiters = postgres_waiters.clone();
            let replica_reader = read_replica.clone();
            observe_postgres_pools(move || {
                let mut pools = vec![primary_waiters.snapshot(&primary_pool, DbPoolRole::Primary)];
                if let Some(replica) = &replica_reader {
                    pools.push(replica.pool_snapshot());
                }
                pools
            });
        }
        // The limits of each read tier, for every query of the process: its
        // statements carry them (#14400).
        for warning in ou_db_ch::configure_query_guardrail_tiers(env) {
            tracing::warn!(key = %warning.key, "{}", warning.message);
        }
        // The rows nobody waits for are written behind whoever makes them, so that no monitor
        // waits for ClickHouse to be judged (#17211). `drain_background_tasks` writes the last.
        let clickhouse = clickhouse_client_with_env(&settings.clickhouse, env)?.writing_behind();
        let (cache, local_cache) = match CacheMode::from_env(env)
            .map_err(|error| AppError::Datastore(format!("Valkey: {error}")))?
        {
            CacheMode::InProcess { max_capacity } => {
                tracing::info!(
                    max_capacity,
                    "running in single-node in-process cache/pubsub mode (zero Valkey: VALKEY_HOST/REDIS_HOST unset)"
                );
                let kept = PgKeptValues::new(postgres.clone()).sealing(seal(env), KEPT_SEALED);
                (
                    None,
                    Arc::new(
                        LocalCacheBackend::in_place_of_valkey(max_capacity)
                            .keeping_in(Arc::new(kept), KEPT_IN_POSTGRES)
                            .with_a_copy_of(copied_keys_start()),
                    ),
                )
            }
            CacheMode::Valkey { url, tls } => (
                Some(Arc::new(
                    connect_valkey(&url, &tls, valkey_timeouts, valkey_wait).await?,
                )),
                Arc::new(LocalCacheBackend::new(LOCAL_CACHE_CAPACITY)),
            ),
        };
        let blob = blob_store(env)?;
        Ok(Self {
            postgres,
            postgres_waiters,
            postgres_tls,
            read_replica,
            clickhouse,
            cache,
            blob,
            local_cache,
        })
    }

    /// Goes on in a Valkey with what the server kept in PostgreSQL before it was given one
    /// (#17552, #17582). What cannot be handed over is tried again at the next start.
    pub async fn take_over_kept_values(&self, env: &EnvSource) {
        let Some(valkey) = &self.cache else {
            return;
        };
        let kept = PgKeptValues::new(self.postgres.clone()).sealing(seal(env), KEPT_SEALED);
        let copied = PgCopiedValues::new(self.postgres.clone());
        let handed_over = async {
            let kept = kept.hand_over_to(valkey.as_ref()).await?;
            let copied = copied.hand_over_to(valkey, &seal(env)).await?;
            Ok::<_, CacheError>((kept, copied))
        };
        match handed_over.await {
            Ok((0, 0)) => {}
            Ok((kept, copied)) => tracing::info!(
                kept,
                copied,
                "Valkey has what this server kept in PostgreSQL while it had none"
            ),
            Err(error) => tracing::error!(
                %error,
                "Could not hand over to Valkey what this server kept in PostgreSQL while it had none, so a page that was cut short may not be finished"
            ),
        }
    }

    /// The copy in PostgreSQL of what a server without Valkey holds; none beside a Valkey.
    pub fn cache_copy(&self, env: &EnvSource) -> Option<CacheCopy> {
        let own = self
            .cache
            .is_none()
            .then(|| Arc::clone(&self.local_cache))?;
        Some(CacheCopy::new(own, self.postgres.clone(), seal(env)))
    }

    /// How this process shares its PostgreSQL pool between its queue jobs, the
    /// probes' requests for work and everything else (#14723).
    pub fn connection_shares(&self, env: &EnvSource) -> ConnectionShares {
        let pool_size = self.postgres.options().get_max_connections();
        ConnectionShares::from_env(env, pool_size, &mut Vec::new())
    }

    /// The server's cache, whichever it is: Valkey when one is configured, otherwise the
    /// process's own [`LocalCacheBackend`]. What a part of the server keeps for a while, counts,
    /// locks or tells other parts goes here, so that it works without Valkey too (#17502).
    pub fn server_cache(&self) -> Arc<dyn ServerCache> {
        match &self.cache {
            Some(valkey) => Arc::clone(valkey) as Arc<dyn ServerCache>,
            None => Arc::clone(&self.local_cache) as Arc<dyn ServerCache>,
        }
    }

    /// Unified cache/lock/pubsub handle: Valkey when configured, otherwise
    /// the shared in-process [`LocalCacheBackend`].
    pub fn app_cache(&self) -> Arc<AppCache> {
        match &self.cache {
            Some(valkey) => Arc::new(AppCache::Valkey(Arc::clone(valkey))),
            None => Arc::new(AppCache::Local(Arc::clone(&self.local_cache))),
        }
    }

    /// Active [`CacheBackend`]: Valkey in HA mode, [`LocalCacheBackend`] in single-node mode.
    pub fn cache_backend(&self) -> Arc<dyn CacheBackend> {
        match &self.cache {
            Some(valkey) => Arc::clone(valkey) as Arc<dyn CacheBackend>,
            None => Arc::clone(&self.local_cache) as Arc<dyn CacheBackend>,
        }
    }

    /// Active [`AtomicCacheBackend`]: Valkey in HA mode, [`LocalCacheBackend`] in single-node mode.
    pub fn atomic_cache(&self) -> Arc<dyn AtomicCacheBackend> {
        match &self.cache {
            Some(valkey) => Arc::clone(valkey) as Arc<dyn AtomicCacheBackend>,
            None => Arc::clone(&self.local_cache) as Arc<dyn AtomicCacheBackend>,
        }
    }

    /// Active [`DistributedLock`]: Valkey in HA mode, [`LocalCacheBackend`] in single-node mode.
    pub fn distributed_lock(&self) -> Arc<dyn DistributedLock> {
        match &self.cache {
            Some(valkey) => Arc::clone(valkey) as Arc<dyn DistributedLock>,
            None => Arc::clone(&self.local_cache) as Arc<dyn DistributedLock>,
        }
    }

    /// As [`distributed_lock`](Self::distributed_lock), for work that must not stop while Valkey
    /// is away: its locks are this process's own then, shared by all who ask here.
    pub fn lock_while_away_too(&self) -> Arc<LockWhileAwayToo> {
        Arc::new(LockWhileAwayToo::new(
            self.distributed_lock(),
            Arc::clone(&self.local_cache),
        ))
    }

    /// Active [`PubSubBackend`]: Valkey in HA mode, [`LocalCacheBackend`] in single-node mode.
    pub fn pubsub_backend(&self) -> Arc<dyn PubSubBackend> {
        match &self.cache {
            Some(valkey) => Arc::clone(valkey) as Arc<dyn PubSubBackend>,
            None => Arc::clone(&self.local_cache) as Arc<dyn PubSubBackend>,
        }
    }
}

/// Returns `true` when the operator explicitly configured a persistent blob
/// store backend or local directory (`BLOB_STORE_BACKEND` or
/// `BLOB_STORE_LOCAL_DIR`). When `false`, [`blob_store`] falls back to an
/// ephemeral container temp/memory store, so callers like Session Replay keep
/// chunk payloads durably inside ClickHouse instead of offloading them (`#14396`).
pub fn blob_store_is_explicitly_configured(env: &EnvSource) -> bool {
    env.get_non_empty("BLOB_STORE_BACKEND").is_some()
        || env.get_non_empty("BLOB_STORE_LOCAL_DIR").is_some()
}

/// Builds the [`BlobStore`] named by `BLOB_STORE_*` in `env`.
///
/// When neither `BLOB_STORE_BACKEND` nor `BLOB_STORE_LOCAL_DIR` is explicitly
/// set, tries the default `./data/blobs` directory first, then falls back to
/// `<temp_dir>/oneuptime-blobs` when the working directory is not writable
/// (e.g., distroless non-root containers), and finally to an in-memory store
/// when the entire filesystem is read-only (e.g., hardened Kubernetes pods).
/// Explicitly configured backends or directories still fail loudly on error.
pub fn blob_store(env: &EnvSource) -> Result<BlobStore, AppError> {
    let fallback_dir = std::env::temp_dir().join("oneuptime-blobs");
    blob_store_with_fallbacks(env, None, &fallback_dir)
}

/// Inner helper for [`blob_store`] allowing deterministic fallback tests.
pub fn blob_store_with_fallbacks(
    env: &EnvSource,
    default_dir_override: Option<&Path>,
    temp_fallback_dir: &Path,
) -> Result<BlobStore, AppError> {
    let (mut config, is_explicit) = BlobBackendConfig::from_env_with_explicit(env)
        .map_err(|error| AppError::Datastore(format!("BlobStore: {error}")))?;
    if !is_explicit {
        if let Some(dir) = default_dir_override {
            config = BlobBackendConfig::LocalFs {
                root_dir: dir.to_path_buf(),
            };
        }
    }
    match BlobStore::from_config(&config) {
        Ok(store) => Ok(store),
        Err(first_err) if !is_explicit => {
            let fallback_cfg = BlobBackendConfig::LocalFs {
                root_dir: temp_fallback_dir.to_path_buf(),
            };
            match BlobStore::from_config(&fallback_cfg) {
                Ok(store) => {
                    tracing::warn!(
                        error = %first_err,
                        fallback_dir = %temp_fallback_dir.display(),
                        "default blob directory is not writable; using temp directory (set BLOB_STORE_BACKEND or BLOB_STORE_LOCAL_DIR for persistent blob storage)"
                    );
                    Ok(store)
                }
                Err(temp_err) => {
                    tracing::warn!(
                        error = %first_err,
                        temp_error = %temp_err,
                        "default and temp blob directories are not writable; falling back to in-memory blob store (set BLOB_STORE_BACKEND or BLOB_STORE_LOCAL_DIR for persistent blob storage)"
                    );
                    BlobStore::from_config(&BlobBackendConfig::Memory)
                        .map_err(|error| AppError::Datastore(format!("BlobStore: {error}")))
                }
            }
        }
        Err(error) => Err(AppError::Datastore(format!("BlobStore: {error}"))),
    }
}

/// The options of the server's own pool: at most `pool_size` connections,
/// waiting `DATABASE_CONNECTION_TIMEOUT_MS` for one, and keeping them as
/// `session` says (`DATABASE_IDLE_TIMEOUT_MS`, `DATABASE_CONNECTION_MAX_LIFETIME_MS`).
/// Every statement on it is given up when PostgreSQL does not answer it within
/// `DATABASE_QUERY_TIMEOUT_MS` (#17633).
pub fn server_pool_options(
    pool_size: u32,
    settings: &PostgresSettings,
    session: &PostgresSessionSettings,
) -> PgPoolOptions {
    let pool = PgPoolOptions::new()
        .max_connections(pool_size)
        .acquire_timeout(Duration::from_millis(settings.connect_timeout_ms.max(1)))
        .answer_within(session.query_timeout());
    ou_db_pg::session::with_pool_timings(pool, session)
}

/// A pool of one connection that stays one session, for what PostgreSQL tells a session alone,
/// where the server's own pool goes through a pooler that may not keep its sessions
/// ([`PostgresSettings::for_sessions`], #17260).
pub(crate) fn session_pool(env: &EnvSource) -> Option<PgPool> {
    let mut warnings = Vec::new();
    let settings = DatastoreConfig::from_env(env)
        .postgres
        .for_sessions(env, &mut warnings)?;
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    // What is wrong with these is said where the server's own pool is made.
    let session = PostgresSessionSettings::from_env(env, &mut Vec::new());
    let pool = server_pool_options(1, &settings, &session)
        .connect_lazy_with(server_postgres_options(&settings, &session));
    // The log says a change of the password where the server's own pool is made.
    follow_password_file(env, vec![pool.clone()], |_| ());
    Some(pool)
}

/// How the server's own pool connects: as [`postgres_options`], each
/// connection asking for `session`'s settings (`DATABASE_STATEMENT_TIMEOUT_MS`,
/// `DATABASE_LOCK_TIMEOUT_MS` and the rest) as Node's pool did. `oneuptime
/// migrate`'s pools never ask for them.
pub fn server_postgres_options(
    settings: &PostgresSettings,
    session: &PostgresSessionSettings,
) -> PgConnectOptions {
    ou_db_pg::session::with_session_settings(postgres_options(settings), session)
}

/// How the app connects to the PostgreSQL in `settings`: its TLS as Node's
/// `DATABASE_SSL_*` asks for it.
pub fn postgres_options(settings: &PostgresSettings) -> PgConnectOptions {
    let options = PgConnectOptions::new()
        .host(&settings.host)
        .port(settings.port)
        .username(&settings.username)
        .password(&settings.password)
        .database(&settings.database)
        .application_name("oneuptime-app");
    let Some(tls) = &settings.tls else {
        return options.ssl_mode(PgSslMode::Disable);
    };
    let mut options = options.ssl_mode(if tls.verify {
        PgSslMode::VerifyFull
    } else {
        PgSslMode::Require
    });
    // Without a CA of its own, the server's certificate chains to this process's
    // roots, as Node checks it: sqlx trusts the certificates of the file
    // NODE_EXTRA_CA_CERTS names beside the web PKI's.
    let ca = tls.ca_pem.as_ref().map(|ca| ca.as_bytes().to_vec());
    if let Some(ca) = ca.or_else(process_extra_certificates_pem) {
        options = options.ssl_root_cert_from_pem(ca);
    }
    if let Some(cert) = &tls.cert_pem {
        options = options.ssl_client_cert_from_pem(cert.as_bytes());
    }
    if let Some(key) = &tls.key_pem {
        options = options.ssl_client_key_from_pem(key.as_bytes());
    }
    options
}

/// Rustls `CertificateError` tokens mapped to human-readable descriptions and
/// canonical error codes.
const RUSTLS_CERT_ERRORS: &[(&str, &str, &str)] = &[
    (
        "UnknownIssuer",
        "certificate signed by unknown issuer",
        "UnknownIssuer",
    ),
    (
        "NotValidForName",
        "certificate is not valid for this host name or IP address",
        "NotValidForName",
    ),
    ("Expired", "certificate has expired", "Expired"),
    ("NotValidYet", "certificate is not yet valid", "NotValidYet"),
    (
        "BadSignature",
        "certificate signature is invalid",
        "BadSignature",
    ),
    (
        "BadEncoding",
        "certificate encoding is invalid",
        "BadEncoding",
    ),
    ("Revoked", "certificate has been revoked", "Revoked"),
    (
        "InvalidPurpose",
        "certificate is not valid for server authentication",
        "InvalidPurpose",
    ),
    (
        "UnhandledCriticalExtension",
        "certificate has an unhandled critical extension",
        "UnhandledCriticalExtension",
    ),
    (
        "UnknownRevocationStatus",
        "certificate revocation status could not be determined",
        "UnknownRevocationStatus",
    ),
    (
        "ExpiredRevocationList",
        "certificate revocation list has expired",
        "ExpiredRevocationList",
    ),
    (
        "ApplicationVerificationFailure",
        "certificate rejected by verification policy",
        "ApplicationVerificationFailure",
    ),
];

/// Extracts `(human_message, code)` from a rustls certificate verification error
/// string, or `None` for any non-certificate error.
pub fn find_postgres_certificate_error_text(text: &str) -> Option<(String, &'static str)> {
    // Rustls 0.23 Display messages for rich certificate errors (e.g.
    // `invalid peer certificate: certificate not valid for name "127.0.0.1"; ...`).
    if let Some((_, detail)) = text.split_once("invalid peer certificate:") {
        let trimmed = detail.trim();
        if trimmed.contains("certificate not valid for name") {
            return Some((trimmed.to_string(), "NotValidForName"));
        }
        if trimmed.contains("certificate expired") {
            return Some((trimmed.to_string(), "Expired"));
        }
        if trimmed.contains("certificate not valid yet") {
            return Some((trimmed.to_string(), "NotValidYet"));
        }
    }
    for &(token, description, code) in RUSTLS_CERT_ERRORS {
        if text.contains(token) {
            return Some((description.to_string(), code));
        }
    }
    if let Some((_, detail)) = text.split_once("invalid peer certificate:") {
        let trimmed = detail.trim();
        let message = if trimmed.is_empty() {
            "peer certificate failed verification".to_string()
        } else {
            trimmed.to_string()
        };
        return Some((message, "InvalidCertificate"));
    }
    None
}

/// Explains a PostgreSQL TLS certificate verification failure in the operator-
/// facing format documented in `HelmChart/Public/oneuptime/docs/databases.md`
/// and `oneuptime-health.md` (`grep "TLS verification of PostgreSQL"`), or
/// returns `None` if `error` is not a certificate verification failure or
/// verification is disabled.
pub fn describe_postgres_tls_error_text(text: &str, info: &PostgresTlsInfo) -> Option<String> {
    if !info.verify {
        return None;
    }
    let (message, code) = find_postgres_certificate_error_text(text)?;
    let signer = if info.has_ca {
        "the CA in DATABASE_SSL_CA"
    } else {
        "a public CA this server trusts, as DATABASE_SSL_CA is empty"
    };
    let host = if info.host.trim().is_empty() {
        "the PostgreSQL host"
    } else {
        info.host.trim()
    };
    Some(format!(
        "TLS verification of PostgreSQL's certificate failed: {message} ({code}). \
         OneUptime checks the certificate (DATABASE_SSL_REJECT_UNAUTHORIZED=true): {signer} must have signed it, for {host}. \
         Give the CA that signed it in DATABASE_SSL_CA (externalPostgres.ssl.ca, or its existingSecret, in the Helm chart), \
         connect by a host name or address the certificate holds, or renew a certificate that expired."
    ))
}

/// Inspects `error` and its `source()` chain for a PostgreSQL TLS certificate
/// verification failure and returns the explanatory message, or `None`.
pub fn describe_postgres_tls_error_with_info(
    error: &sqlx::Error,
    info: &PostgresTlsInfo,
) -> Option<String> {
    if !info.verify {
        return None;
    }
    if let Some(explained) = describe_postgres_tls_error_text(&error.to_string(), info) {
        return Some(explained);
    }
    let mut source = error.source();
    for _ in 0..8 {
        let Some(cause) = source else {
            break;
        };
        if let Some(explained) = describe_postgres_tls_error_text(&cause.to_string(), info) {
            return Some(explained);
        }
        source = cause.source();
    }
    None
}

/// Convenience wrapper around [`describe_postgres_tls_error_with_info`] taking [`PostgresSettings`].
pub fn describe_postgres_tls_error(
    error: &sqlx::Error,
    settings: &PostgresSettings,
) -> Option<String> {
    let info = PostgresTlsInfo::from_settings(settings);
    describe_postgres_tls_error_with_info(error, &info)
}

/// A client of the ClickHouse in `settings` with default insert settings.
pub fn clickhouse_client(settings: &ClickHouseSettings) -> Result<ClickHouseClient, AppError> {
    clickhouse_client_with_env(settings, &EnvSource::default())
}

/// A client of the ClickHouse in `settings`, applying registered telemetry
/// async-insert and fan-in settings from `env` (`#14434`).
pub fn clickhouse_client_with_env(
    settings: &ClickHouseSettings,
    env: &EnvSource,
) -> Result<ClickHouseClient, AppError> {
    let mut config = ClickHouseConfig::new(settings.url.clone());
    config.database = settings.database.clone();
    config.username = settings.username.clone();
    config.password = settings.password.clone();
    config.request_timeout = CLICKHOUSE_REQUEST_TIMEOUT;
    config.tls_ca_pem = settings.tls.as_ref().map(|tls| tls.ca_pem.clone());
    config.tls_client_pem = settings.tls.as_ref().and_then(|tls| tls.client_pem.clone());
    config.insert_settings = ClickHouseInsertSettings::from_env(env);
    // How inserts are compressed, the requests open at once, how long an
    // idle connection is kept and the ceilings of reads (#14400), and where
    // reads go when CLICKHOUSE_READ_HOST names an endpoint (#14692).
    let mut warnings = config.apply_env(env);
    config.read_endpoint = settings.read_endpoint(env, &mut warnings);
    for warning in warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    ClickHouseClient::new(config)
        .map_err(|error| AppError::Datastore(format!("ClickHouse: {error}")))
}

/// Extracts a credential-free `host[:port]` label from a Valkey/Redis URL for
/// operator logs and `/status/ready` messages without ever exposing passwords.
pub fn valkey_endpoint_label(url: &str) -> String {
    let without_scheme = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = without_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host)
        .trim();
    if host_port.is_empty() {
        "Valkey".to_string()
    } else {
        host_port.to_string()
    }
}

/// Connects to the Valkey at `url`, trying again each second until `wait`
/// has passed, as Node's boot waits for Redis; each connection and command
/// held to `timeouts` (`VALKEY_CONNECT_TIMEOUT_MS`, `VALKEY_COMMAND_TIMEOUT_MS`).
pub async fn connect_valkey(
    url: &str,
    tls: &ValkeyTls,
    timeouts: ValkeyTimeouts,
    wait: Duration,
) -> Result<ValkeyCacheBackend, AppError> {
    let endpoint = valkey_endpoint_label(url);
    let deadline = Instant::now() + wait;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let attempt = tokio::time::timeout(
            left.max(Duration::from_secs(1)),
            ValkeyCacheBackend::connect_with(url, tls, timeouts),
        )
        .await;
        let error = match attempt {
            Ok(Ok(backend)) => {
                // The server's one connection: Node's `primary` client.
                backend.record_connection_metrics("primary");
                return Ok(backend);
            }
            Ok(Err(error)) => error.to_string(),
            Err(_) => "it did not answer".to_string(),
        };
        if Instant::now() >= deadline {
            return Err(AppError::Datastore(format!(
                "Valkey at {endpoint} could not be reached: {error}"
            )));
        }
        tracing::warn!(
            endpoint = %endpoint,
            %error,
            "Valkey could not be reached yet; trying again"
        );
        tokio::time::sleep(Duration::from_secs(1).min(left)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valkey_endpoint_label_strips_credentials_and_paths() {
        assert_eq!(
            valkey_endpoint_label("redis://127.0.0.1:6379/0"),
            "127.0.0.1:6379"
        );
        assert_eq!(
            valkey_endpoint_label("rediss://:super-secret@valkey.internal:6380/2?tls=true"),
            "valkey.internal:6380"
        );
        assert_eq!(
            valkey_endpoint_label("redis://admin:p@ssword@cache.local:6379/1"),
            "cache.local:6379"
        );
        assert_eq!(
            valkey_endpoint_label("rediss://:pw@[::1]:6379/0"),
            "[::1]:6379"
        );
        assert_eq!(valkey_endpoint_label(""), "Valkey");
        assert_eq!(valkey_endpoint_label("redis://:only-secret@/0"), "Valkey");
    }
}
