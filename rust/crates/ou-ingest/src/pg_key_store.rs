//! The ingest's key store on PostgreSQL: what Node's ingest authentication
//! reads, in Node's tables and with Node's caches.
//!
//! - Telemetry ingestion keys, through [`PgIngestionKeys`]: the same lookups
//!   and caches the OTLP routes use, shared with them.
//! - IoT device credentials (`IoTDeviceCredentialService.getCredentialContext`):
//!   an MQTT device's credential, kept a minute (one no credential has, ten
//!   seconds) under the credential's generation, which every Node and Rust
//!   process shares on Valkey (`iot-device-credential-generation`).
//! - Cloud stream connections (`CloudStreamAuthenticator`): the connection a
//!   stream key names, kept a minute (one there is none of, ten seconds),
//!   and the key held to the connection's live key hashes.
//! - The cluster key, as the installation's [`ClusterKeyAuthorization`] accepts it.
//!
//! What a project may do (blocked, pay-as-you-go) is the keys' admission.

use crate::auth::{
    CloudStreamConnection, IngestionKeyError, IoTDeviceCredential, KeyType, TelemetryKeyPolicy,
    TelemetryKeyStore,
};
use crate::wire::ct_eq_bytes;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_cache::{CacheBackend, PubSubBackend};
use ou_security::ClusterKeyAuthorization;
use ou_telemetry::auth::{
    InMemoryRpmLimiter, RpmRateLimiter, TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType,
};
use ou_telemetry::cache_generations::CacheGenerations;
use ou_telemetry::ingestion_keys::{is_uuid, secret_digest, PgIngestionKeys, KEY_GENERATION_TTL};
use ou_telemetry::ttl_cache::TtlCache;
use parking_lot::Mutex;
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::Row;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

/// The namespace of the device credentials' generations (`IOT_DEVICE_CREDENTIAL_GENERATION_NAMESPACE`).
pub const IOT_DEVICE_CREDENTIAL_GENERATION_NAMESPACE: &str = "iot-device-credential-generation";
/// How long a credential, or a cloud stream connection, is kept once read.
pub const POSITIVE_TTL: Duration = Duration::from_secs(60);
/// How long an id no credential, or no connection, has is remembered.
pub const NEGATIVE_TTL: Duration = Duration::from_secs(10);
/// A stream key's prefix (`CLOUD_STREAM_KEY_PREFIX`).
pub const CLOUD_STREAM_KEY_PREFIX: &str = "oucs";
/// How many hex digits a stream key's secret has (`CLOUD_STREAM_KEY_SECRET_LENGTH`).
pub const CLOUD_STREAM_KEY_SECRET_LENGTH: usize = 64;
/// The longest a stream key may be (`CLOUD_STREAM_MAX_KEY_LENGTH`).
pub const CLOUD_STREAM_MAX_KEY_LENGTH: usize = 4096;
/// How many replaced keys of a connection still work until they expire (`CLOUD_STREAM_MAX_PREVIOUS_KEYS`).
pub const CLOUD_STREAM_MAX_PREVIOUS_KEYS: usize = 3;

const MAX_CACHED_CREDENTIALS: usize = 10_000;
const MAX_CACHED_CONNECTIONS: usize = 5_000;

/// The namespace of the throttle on recording a device's connection (`LAST_CONNECTED_CACHE_NAMESPACE`).
pub const LAST_CONNECTED_CACHE_NAMESPACE: &str = "iot-device-credential-last-connected";
/// How long a device's connection is recorded only once (`LAST_CONNECTED_THROTTLE_SECONDS`).
pub const LAST_CONNECTED_THROTTLE: Duration = Duration::from_secs(60);

const DEVICE_SQL: &str = r#"SELECT c."projectId"::text AS project_id, c."iotFleetId"::text AS iot_fleet_id, c."externalId" AS external_id, c."secretKey" AS secret_key, c."isEnabled" AS is_enabled, f.name AS fleet_name FROM "IoTDeviceCredential" c LEFT JOIN "IoTFleet" f ON f._id = c."iotFleetId" AND f."deletedAt" IS NULL WHERE c._id = $1::uuid AND c."deletedAt" IS NULL LIMIT 1"#;
const STREAM_SQL: &str = r#"SELECT "projectId"::text AS project_id, provider, "isEnabled" AS is_enabled, "streamKeyHashes" AS stream_key_hashes FROM "CloudConnection" WHERE _id = $1::uuid AND "deletedAt" IS NULL LIMIT 1"#;
const MARK_CONNECTED_SQL: &str = r#"UPDATE "IoTDeviceCredential" SET "lastConnectedAt" = $1, "updatedAt" = CURRENT_TIMESTAMP WHERE "_id" = $2::uuid"#;

/// A cloud stream connection as kept (`CachedStreamConnection`).
#[derive(Debug, Clone)]
struct StreamConnection {
    project_id: String,
    provider: String,
    is_enabled: bool,
    key_hashes: CloudStreamKeyHashes,
}

/// The hashes of a connection's stream keys (`CloudStreamKeyHashes`), as read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloudStreamKeyHashes {
    /// The hash of the connection's key now.
    pub current: Option<String>,
    /// The hashes of replaced keys, each with when it stops working.
    pub previous: Vec<(String, DateTime<Utc>)>,
    /// Google Cloud: the push service account the key was made for.
    pub push_service_account: Option<String>,
}

impl CloudStreamKeyHashes {
    /// The hashes a key may match at `now`: the current one, and each
    /// replaced one until it expires (`getLiveCloudStreamKeyHashes`).
    pub fn live(&self, now: DateTime<Utc>) -> Vec<&str> {
        self.current
            .iter()
            .map(String::as_str)
            .chain(
                self.previous
                    .iter()
                    .filter(|(_, expires_at)| *expires_at > now)
                    .map(|(hash, _)| hash.as_str()),
            )
            .collect()
    }
}

/// The connection id a stream key names, when it is one: `oucs_<id>_<secret>`,
/// the id a lower-case UUID and the secret 64 lower-case hex digits
/// (`parseCloudStreamKey`).
pub fn parse_cloud_stream_key(value: &str) -> Option<String> {
    let key = value.trim();
    // JavaScript's length: UTF-16 code units.
    if key.is_empty() || key.encode_utf16().count() > CLOUD_STREAM_MAX_KEY_LENGTH {
        return None;
    }
    let parts: Vec<&str> = key.split('_').collect();
    let [prefix, connection_id, secret] = parts.as_slice() else {
        return None;
    };
    let is_key = *prefix == CLOUD_STREAM_KEY_PREFIX
        && is_uuid(connection_id)
        && *connection_id == connection_id.to_lowercase()
        && secret.len() == CLOUD_STREAM_KEY_SECRET_LENGTH
        && is_lower_hex(secret);
    is_key.then(|| connection_id.to_string())
}

fn is_lower_hex(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// A stored key hash: 64 lower-case hex digits.
fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64 && is_lower_hex(value)
}

/// A time as Node's `readTime` takes one: an ISO-8601 string.
fn read_time(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = value?.as_str()?;
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|time| time.with_timezone(&Utc))
}

/// A connection's `streamKeyHashes` as Node reads them (`readCloudStreamKeyHashes`):
/// what is not well formed is no hash.
pub fn read_cloud_stream_key_hashes(value: Option<&Value>) -> CloudStreamKeyHashes {
    let mut hashes = CloudStreamKeyHashes::default();
    let Some(Value::Object(stored)) = value else {
        return hashes;
    };
    if let Some(Value::Object(current)) = stored.get("current") {
        let hash = current.get("hash").and_then(Value::as_str);
        if let (Some(hash), Some(_)) = (hash, read_time(current.get("createdAt"))) {
            if is_sha256_hex(hash) {
                hashes.current = Some(hash.to_string());
            }
        }
    }
    if let Some(Value::Array(previous)) = stored.get("previous") {
        for item in previous.iter().take(CLOUD_STREAM_MAX_PREVIOUS_KEYS) {
            let hash = item.get("hash").and_then(Value::as_str);
            if let (Some(hash), Some(expires_at)) = (hash, read_time(item.get("expiresAt"))) {
                if is_sha256_hex(hash) {
                    hashes.previous.push((hash.to_string(), expires_at));
                }
            }
        }
    }
    hashes.push_service_account = stored
        .get("pushServiceAccount")
        .and_then(Value::as_str)
        .filter(|account| is_service_account_email(account))
        .map(ToString::to_string);
    hashes
}

/// Whether `value` names a domain of at least `minimum_labels` labels of
/// lower-case letters, digits and inner dashes (`isDomainName`).
fn is_domain_name(value: &str, minimum_labels: usize) -> bool {
    if value.is_empty() || value.len() > 253 {
        return false;
    }
    let labels: Vec<&str> = value.split('.').collect();
    labels.len() >= minimum_labels
        && labels.iter().all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
}

/// A service account's email as Google writes it:
/// `name@<project domain>.iam.gserviceaccount.com` (`isServiceAccountEmail`).
pub fn is_service_account_email(value: &str) -> bool {
    const SUFFIX: &str = ".iam.gserviceaccount.com";
    let Some(at) = value.find('@') else {
        return false;
    };
    if value.len() > 254 || at == 0 || value[at + 1..].contains('@') || !value.ends_with(SUFFIX) {
        return false;
    }
    let name = &value[..at];
    let domain = value
        .get(at + 1..value.len() - SUFFIX.len())
        .unwrap_or_default();
    (6..=30).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        && is_domain_name(domain, 1)
}

/// The ingest's key store on PostgreSQL.
pub struct PgTelemetryKeyStore {
    keys: Arc<PgIngestionKeys>,
    cache: Option<Arc<dyn CacheBackend>>,
    device_generations: CacheGenerations,
    devices: Mutex<TtlCache<Option<IoTDeviceCredential>>>,
    streams: Mutex<TtlCache<Option<StreamConnection>>>,
    cluster_key: Arc<ClusterKeyAuthorization>,
    rate_limiter: Arc<dyn RpmRateLimiter>,
}

/// Nothing the store holds is printed.
impl fmt::Debug for PgTelemetryKeyStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgTelemetryKeyStore")
            .field("keys", &self.keys)
            .finish_non_exhaustive()
    }
}

impl PgTelemetryKeyStore {
    /// The store over `keys` (shared with the OTLP routes' lookup), the
    /// device credentials' generations shared on `cache` and announced on
    /// `pubsub`, and the installation's `cluster_key`.
    pub fn new(
        keys: Arc<PgIngestionKeys>,
        cache: Option<Arc<dyn CacheBackend>>,
        pubsub: Option<Arc<dyn PubSubBackend>>,
        cluster_key: Arc<ClusterKeyAuthorization>,
    ) -> Self {
        Self {
            device_generations: CacheGenerations::new(
                IOT_DEVICE_CREDENTIAL_GENERATION_NAMESPACE,
                "IoT device credentials",
                KEY_GENERATION_TTL,
                cache.clone(),
                pubsub,
                keys.clock(),
            ),
            cache,
            keys,
            devices: Mutex::new(TtlCache::new(MAX_CACHED_CREDENTIALS)),
            streams: Mutex::new(TtlCache::new(MAX_CACHED_CONNECTIONS)),
            cluster_key,
            rate_limiter: Arc::new(InMemoryRpmLimiter::new()),
        }
    }

    /// The store, counting its keys' requests against their per-minute
    /// ceilings with `limiter`: Valkey's ([`ValkeyRpmLimiter`]), where every
    /// Node and Rust process counts them together. Without one, each
    /// process counts its own.
    ///
    /// [`ValkeyRpmLimiter`]: ou_telemetry::key_rate_limit::ValkeyRpmLimiter
    pub fn with_rate_limiter(self, limiter: Arc<dyn RpmRateLimiter>) -> Self {
        Self {
            rate_limiter: limiter,
            ..self
        }
    }

    /// The keys the store reads through.
    pub fn keys(&self) -> Arc<PgIngestionKeys> {
        Arc::clone(&self.keys)
    }

    /// Starts a new generation of each of the credentials `credential_ids`,
    /// so every process reads them again: what Node's service does after a
    /// credential is changed or deleted.
    pub async fn forget_iot_devices(&self, credential_ids: &[String]) {
        let keys: Vec<String> = credential_ids
            .iter()
            .map(|id| id.to_ascii_lowercase())
            .collect();
        self.device_generations.bump(&keys).await;
    }

    /// Forgets the connection `connection_id`, so it is read again at once
    /// (`CloudStreamAuthenticator.forget`).
    pub fn forget_cloud_stream(&self, connection_id: &str) {
        self.streams.lock().delete(connection_id);
    }

    async fn read_device(
        &self,
        credential_id: &str,
    ) -> Result<Option<IoTDeviceCredential>, IngestionKeyError> {
        let row = sqlx::query(DEVICE_SQL)
            .bind(credential_id)
            .fetch_optional(self.keys.pool())
            .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let text = |column: &str| -> Result<Option<String>, sqlx::Error> {
            Ok(row
                .try_get::<Option<String>, _>(column)?
                .filter(|value| !value.is_empty()))
        };
        let is_enabled = row.try_get::<Option<bool>, _>("is_enabled")? != Some(false);
        let secret = text("secret_key")?.and_then(|stored| self.keys.secrets().reveal(&stored));
        let fields = (
            text("project_id")?,
            text("iot_fleet_id")?,
            text("external_id")?,
            secret.filter(|secret| !secret.is_empty()),
            text("fleet_name")?,
        );
        let (Some(project_id), Some(_), Some(external_id), Some(secret), Some(fleet_name)) = fields
        else {
            return Ok(None);
        };
        Ok(is_enabled.then(|| IoTDeviceCredential {
            credential_id: credential_id.to_string(),
            project_id,
            fleet_name,
            external_id,
            secret_digest: secret_digest(&secret),
            enabled: true,
        }))
    }

    async fn stream_connection(
        &self,
        connection_id: &str,
    ) -> Result<Option<StreamConnection>, IngestionKeyError> {
        let now = self.keys.clock().now();
        if let Some(kept) = self.streams.lock().get(connection_id, now) {
            return Ok(kept);
        }
        let row = sqlx::query(STREAM_SQL)
            .bind(connection_id)
            .fetch_optional(self.keys.pool())
            .await?;
        let connection = match row {
            Some(row) => Some(StreamConnection {
                project_id: row.try_get("project_id")?,
                provider: row
                    .try_get::<Option<String>, _>("provider")?
                    .unwrap_or_default(),
                is_enabled: row.try_get::<Option<bool>, _>("is_enabled")? != Some(false),
                key_hashes: read_cloud_stream_key_hashes(
                    row.try_get::<Option<Value>, _>("stream_key_hashes")?
                        .as_ref(),
                ),
            }),
            None => None,
        };
        let ttl = match connection {
            Some(_) => POSITIVE_TTL,
            None => NEGATIVE_TTL,
        };
        self.streams
            .lock()
            .set(connection_id, connection.clone(), ttl, now);
        Ok(connection)
    }
}

/// A key's policy as the ingest routes read it, with `secret` as its secret.
fn key_policy(policy: TelemetryIngestionKeyPolicy, secret: String) -> TelemetryKeyPolicy {
    let expired = policy.is_expired_at(Utc::now());
    TelemetryKeyPolicy {
        id: policy.ingestion_key_id,
        project_id: policy.project_id,
        secret_key: secret,
        key_type: match policy.key_type {
            TelemetryIngestionKeyType::Server => KeyType::Server,
            TelemetryIngestionKeyType::Browser => KeyType::Browser,
            TelemetryIngestionKeyType::Mobile => KeyType::Mobile,
        },
        enabled: policy.is_enabled,
        expired,
        pinned_service_name: policy.pinned_service_name,
        allowed_origins: policy.allowed_origins,
        vercel_webhook_secret: None,
        requests_per_minute_limit: policy.requests_per_minute_limit,
    }
}

#[async_trait]
impl TelemetryKeyStore for PgTelemetryKeyStore {
    async fn find_key_by_secret(
        &self,
        secret: &str,
    ) -> Result<Option<TelemetryKeyPolicy>, IngestionKeyError> {
        let policy = self.keys.resolve(secret).await?;
        Ok(policy.map(|policy| key_policy(policy, secret.to_string())))
    }

    async fn find_key_by_id(
        &self,
        id: &str,
    ) -> Result<Option<TelemetryKeyPolicy>, IngestionKeyError> {
        let found = self.keys.key_by_id(id).await?;
        Ok(found.map(|(policy, secret)| key_policy(policy, secret)))
    }

    /// The key as it stands; its secret is not read again, only its digest.
    async fn current_key(
        &self,
        id: &str,
        secret_digest: &str,
    ) -> Result<Option<TelemetryKeyPolicy>, IngestionKeyError> {
        let policy = self.keys.current_policy_by_id(id, secret_digest).await?;
        Ok(policy.map(|policy| key_policy(policy, String::new())))
    }

    async fn find_iot_device(
        &self,
        credential_id: &str,
    ) -> Result<Option<IoTDeviceCredential>, IngestionKeyError> {
        if !is_uuid(credential_id) {
            return Ok(None);
        }
        let credential_id = credential_id.to_ascii_lowercase();
        let generation = self.device_generations.get(&credential_id).await;
        let cache_key = format!("{credential_id}|{generation}");
        let clock = self.keys.clock();
        if let Some(kept) = self.devices.lock().get(&cache_key, clock.now()) {
            return Ok(kept);
        }
        let credential = self.read_device(&credential_id).await?;
        let ttl = match credential {
            Some(_) => POSITIVE_TTL,
            None => NEGATIVE_TTL,
        };
        self.devices
            .lock()
            .set(&cache_key, credential.clone(), ttl, clock.now());
        Ok(credential)
    }

    async fn find_cloud_stream(
        &self,
        provider: &str,
        access_key: &str,
    ) -> Result<Option<CloudStreamConnection>, IngestionKeyError> {
        let Some(connection_id) = parse_cloud_stream_key(access_key) else {
            return Ok(None);
        };
        let Some(connection) = self.stream_connection(&connection_id).await? else {
            return Ok(None);
        };
        let key_hash = hex::encode(Sha256::digest(access_key.trim().as_bytes()));
        // Every hash is compared, so the time taken says nothing of which matched.
        let matched = connection
            .key_hashes
            .live(Utc::now())
            .into_iter()
            .filter(|hash| ct_eq_bytes(hash.as_bytes(), key_hash.as_bytes()))
            .count()
            > 0;
        if connection.provider != provider || !matched {
            return Ok(None);
        }
        Ok(Some(CloudStreamConnection {
            connection_id,
            project_id: connection.project_id,
            provider: connection.provider,
            access_key_sha256: key_hash,
            expected_service_account: connection.key_hashes.push_service_account,
            enabled: connection.is_enabled,
        }))
    }

    async fn admit_project(&self, project_id: &str) -> Result<(), IngestionKeyError> {
        self.keys.admission().admit(project_id).await
    }

    async fn mark_key_used(&self, key_id: &str) {
        self.keys.mark_used(key_id).await;
    }

    /// Writes the credential's `lastConnectedAt`, at most once a minute
    /// across processes (the throttle is kept on Valkey); a write that
    /// fails is logged, never told to the device.
    async fn mark_device_connected(&self, credential_id: &str) {
        let throttle_key = format!("{LAST_CONNECTED_CACHE_NAMESPACE}-{credential_id}");
        if let Some(cache) = &self.cache {
            if cache.get(&throttle_key).await.ok().flatten().as_deref() == Some("1") {
                return;
            }
            if let Err(err) = cache
                .set(&throttle_key, "1".to_string(), LAST_CONNECTED_THROTTLE)
                .await
            {
                tracing::debug!("IoTDeviceCredential markConnected cache write failed: {err}");
            }
        }
        if let Err(err) = sqlx::query(MARK_CONNECTED_SQL)
            .bind(Utc::now())
            .bind(credential_id)
            .execute(self.keys.pool())
            .await
        {
            tracing::debug!("MQTT: markConnected failed: {err}");
        }
    }

    fn verify_cluster_key(&self, presented: &str) -> bool {
        self.cluster_key.is_accepted_key(presented)
    }

    fn rate_limiter(&self) -> Arc<dyn RpmRateLimiter> {
        Arc::clone(&self.rate_limiter)
    }
}
