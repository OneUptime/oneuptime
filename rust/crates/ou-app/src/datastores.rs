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

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ou_blob::{BlobBackendConfig, BlobStore};
use ou_cache::{
    AtomicCacheBackend, CacheBackend, CacheError, CacheMode, DistributedLock, LocalCacheBackend,
    LockLease, PubSubBackend, ValkeyCacheBackend, ValkeyTls,
};
use ou_config::{ClickHouseSettings, DatastoreConfig, EnvSource, PostgresSettings};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_http_kit::process_extra_certificates_pem;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions, PgSslMode};
use sqlx::PgPool;
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::AppError;

/// How many connections the app's PostgreSQL pool opens at most.
pub const POSTGRES_POOL_SIZE: u32 = 20;

/// How long a ClickHouse request may take.
pub const CLICKHOUSE_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// Default maximum entry capacity of the in-process cache in single-node mode.
pub const LOCAL_CACHE_CAPACITY: u64 = 100_000;

/// Unified cache, atomic counter, distributed lock, and pub/sub backend active
/// for this process: Valkey in multi-replica HA mode (`VALKEY_HOST` / `REDIS_HOST`),
/// or [`LocalCacheBackend`] in single-node zero-Valkey mode.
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

    fn as_valkey(&self) -> Option<&ValkeyCacheBackend> {
        match self {
            Self::Valkey(v) => v.as_valkey(),
            Self::Local(_) => None,
        }
    }
}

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
}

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
}

#[async_trait]
impl PubSubBackend for AppCache {
    async fn publish(&self, channel: &str, payload: String) -> Result<(), CacheError> {
        match self {
            Self::Valkey(v) => v.publish(channel, payload).await,
            Self::Local(l) => l.publish(channel, payload).await,
        }
    }

    async fn subscribe(&self, channel: &str) -> Result<mpsc::Receiver<String>, CacheError> {
        match self {
            Self::Valkey(v) => v.subscribe(channel).await,
            Self::Local(l) => l.subscribe(channel).await,
        }
    }
}

/// The datastores a server role's stores are built on.
#[derive(Debug, Clone)]
pub struct Datastores {
    /// Node's PostgreSQL database: the pool connects as it is first used.
    pub postgres: PgPool,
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
        let settings = DatastoreConfig::from_env(env);
        for warning in &settings.warnings {
            tracing::warn!(key = %warning.key, "{}", warning.message);
        }
        let postgres = PgPoolOptions::new()
            .max_connections(POSTGRES_POOL_SIZE)
            .acquire_timeout(Duration::from_millis(
                settings.postgres.connect_timeout_ms.max(1),
            ))
            .connect_lazy_with(postgres_options(&settings.postgres));
        let clickhouse = clickhouse_client(&settings.clickhouse)?;
        let (cache, local_cache) = match CacheMode::from_env(env)
            .map_err(|error| AppError::Datastore(format!("Valkey: {error}")))?
        {
            CacheMode::InProcess { max_capacity } => {
                tracing::info!(
                    max_capacity,
                    "running in single-node in-process cache/pubsub mode (zero Valkey: VALKEY_HOST/REDIS_HOST unset)"
                );
                (None, Arc::new(LocalCacheBackend::new(max_capacity)))
            }
            CacheMode::Valkey { url, tls } => (
                Some(Arc::new(connect_valkey(&url, &tls, valkey_wait).await?)),
                Arc::new(LocalCacheBackend::new(LOCAL_CACHE_CAPACITY)),
            ),
        };
        let blob = blob_store(env)?;
        Ok(Self {
            postgres,
            clickhouse,
            cache,
            blob,
            local_cache,
        })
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

    /// Active [`PubSubBackend`]: Valkey in HA mode, [`LocalCacheBackend`] in single-node mode.
    pub fn pubsub_backend(&self) -> Arc<dyn PubSubBackend> {
        match &self.cache {
            Some(valkey) => Arc::clone(valkey) as Arc<dyn PubSubBackend>,
            None => Arc::clone(&self.local_cache) as Arc<dyn PubSubBackend>,
        }
    }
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

/// A client of the ClickHouse in `settings`.
pub fn clickhouse_client(settings: &ClickHouseSettings) -> Result<ClickHouseClient, AppError> {
    let mut config = ClickHouseConfig::new(settings.url.clone());
    config.database = settings.database.clone();
    config.username = settings.username.clone();
    config.password = settings.password.clone();
    config.request_timeout = CLICKHOUSE_REQUEST_TIMEOUT;
    config.tls_ca_pem = settings.tls.as_ref().map(|tls| tls.ca_pem.clone());
    config.tls_client_pem = settings.tls.as_ref().and_then(|tls| tls.client_pem.clone());
    ClickHouseClient::new(config)
        .map_err(|error| AppError::Datastore(format!("ClickHouse: {error}")))
}

/// Connects to the Valkey at `url`, trying again each second until `wait`
/// has passed, as Node's boot waits for Redis.
pub async fn connect_valkey(
    url: &str,
    tls: &ValkeyTls,
    wait: Duration,
) -> Result<ValkeyCacheBackend, AppError> {
    let deadline = Instant::now() + wait;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let attempt = tokio::time::timeout(
            left.max(Duration::from_secs(1)),
            ValkeyCacheBackend::connect_with_tls(url, tls),
        )
        .await;
        let error = match attempt {
            Ok(Ok(backend)) => return Ok(backend),
            Ok(Err(error)) => error.to_string(),
            Err(_) => "it did not answer".to_string(),
        };
        if Instant::now() >= deadline {
            return Err(AppError::Datastore(format!(
                "Valkey could not be reached: {error}"
            )));
        }
        tracing::warn!(%error, "Valkey could not be reached yet; trying again");
        tokio::time::sleep(Duration::from_secs(1).min(left)).await;
    }
}
