//! The datastores Node's environment names: PostgreSQL (`DATABASE_*`),
//! ClickHouse (`CLICKHOUSE_*`), Valkey (`VALKEY_*`, or Node's `REDIS_*`),
//! and blob storage (`BLOB_STORE_*`).
//!
//! PostgreSQL's pool connects as it is first used, so a server whose
//! database is still starting listens anyway and says so at
//! `/status/ready`; ClickHouse is spoken to over HTTP, one request at a
//! time. Valkey is waited for, as Node's boot waits for it. Blob storage
//! defaults to a local directory (`./data/blobs`) and supports S3, GCS,
//! Azure Blob, and in-memory backends.

use std::sync::Arc;
use std::time::Duration;

use ou_blob::{BlobBackendConfig, BlobStore};
use ou_cache::{CacheMode, ValkeyCacheBackend, ValkeyTls};
use ou_config::{ClickHouseSettings, DatastoreConfig, EnvSource, PostgresSettings};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_http_kit::process_extra_certificates_pem;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions, PgSslMode};
use sqlx::PgPool;
use tokio::time::Instant;

use crate::AppError;

/// How many connections the app's PostgreSQL pool opens at most.
pub const POSTGRES_POOL_SIZE: u32 = 20;

/// How long a ClickHouse request may take.
pub const CLICKHOUSE_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// The datastores a server role's stores are built on.
#[derive(Debug, Clone)]
pub struct Datastores {
    /// Node's PostgreSQL database: the pool connects as it is first used.
    pub postgres: PgPool,
    /// Node's ClickHouse database.
    pub clickhouse: ClickHouseClient,
    /// Valkey, when the environment names one (`VALKEY_HOST` or `REDIS_HOST`);
    /// without one, nothing is shared between replicas through it.
    pub cache: Option<Arc<ValkeyCacheBackend>>,
    /// Blob storage (`ou-blob`), built from `BLOB_STORE_*` settings.
    pub blob: BlobStore,
}

impl Datastores {
    /// Opens the datastores `env` names, waiting up to `valkey_wait` for Valkey.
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
        let cache = match CacheMode::from_env(env)
            .map_err(|error| AppError::Datastore(format!("Valkey: {error}")))?
        {
            CacheMode::InProcess { .. } => None,
            CacheMode::Valkey { url, tls } => {
                Some(Arc::new(connect_valkey(&url, &tls, valkey_wait).await?))
            }
        };
        let blob = blob_store(env)?;
        Ok(Self {
            postgres,
            clickhouse,
            cache,
            blob,
        })
    }
}

/// Builds the [`BlobStore`] named by `BLOB_STORE_*` in `env`.
pub fn blob_store(env: &EnvSource) -> Result<BlobStore, AppError> {
    let config = BlobBackendConfig::from_env(env)
        .map_err(|error| AppError::Datastore(format!("BlobStore: {error}")))?;
    BlobStore::from_config(&config)
        .map_err(|error| AppError::Datastore(format!("BlobStore: {error}")))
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
