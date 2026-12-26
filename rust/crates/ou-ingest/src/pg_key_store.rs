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
//!   stream key names, kept a minute (one there is none of, ten seconds)
//!   under the connection's generation, so one whose streaming was stopped,
//!   or that was paused or deleted, is read again at once; and the key held
//!   to the connection's live key hashes.
//! - The cluster key, as the installation's [`ClusterKeyAuthorization`] accepts it.
//!
//! What a project may do (blocked, pay-as-you-go) is the keys' admission.

use crate::auth::{
    CloudStreamConnection, CloudStreamLookup, CloudStreamRefusalReason, CloudStreamSighting,
    IngestionKeyError, IoTDeviceCredential, KeyType, TelemetryKeyPolicy, TelemetryKeyStore,
};
use crate::wire::ct_eq_bytes;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_cache::{CacheBackend, PubSubBackend};
use ou_security::ClusterKeyAuthorization;
use ou_telemetry::auth::{
    InMemoryRpmLimiter, RpmRateLimiter, TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType,
};
use ou_telemetry::cache_generations::CacheGenerations;
use ou_telemetry::cloud_connection_service::{
    ensure_cloud_connection_service, CLOUD_STREAM_GENERATION_NAMESPACE,
};
use ou_telemetry::cloud_stream_summary::{
    clamp_stream_name, merge_stream_summary, merge_unique_names, write_merged,
    CloudStreamLogSource, CloudStreamMetricSource, CloudStreamRefusalNote, CloudStreamSummary,
    CLOUD_STREAM_MAX_LOG_GROUPS_PER_SOURCE, CLOUD_STREAM_MAX_NAMESPACES_PER_SOURCE,
    CLOUD_STREAM_MAX_SOURCES,
};
use ou_telemetry::ingestion_keys::{is_uuid, secret_digest, PgIngestionKeys, KEY_GENERATION_TTL};
use ou_telemetry::ttl_cache::TtlCache;
use parking_lot::Mutex;
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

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
const MAX_CACHED_TELEMETRY_ALLOWED: usize = 5_000;

/// How often `CloudStreamKeyedConnections` refreshes its full keyed-connection set (60s).
pub const CLOUD_STREAM_KEYED_CONNECTIONS_REFRESH: Duration = Duration::from_secs(60);
/// Minimum interval between miss-triggered refreshes of `CloudStreamKeyedConnections` (10s).
pub const CLOUD_STREAM_KEYED_CONNECTIONS_MISS_REFRESH: Duration = Duration::from_secs(10);
/// Maximum keyed connections cached before failing open (`CLOUD_STREAM_MAX_KEYED_CONNECTIONS`).
pub const CLOUD_STREAM_MAX_KEYED_CONNECTIONS: usize = 50_000;

/// Throttle between Postgres writes of `CloudConnection.streamSummary` per connection (60s).
pub const CLOUD_STREAM_SUMMARY_WRITE_INTERVAL: Duration = Duration::from_secs(60);
const CLOUD_STREAM_MAX_TRACKED_CONNECTIONS: usize = 2_000;

/// The namespace of the throttle on recording a device's connection (`LAST_CONNECTED_CACHE_NAMESPACE`).
pub const LAST_CONNECTED_CACHE_NAMESPACE: &str = "iot-device-credential-last-connected";
/// How long a device's connection is recorded only once (`LAST_CONNECTED_THROTTLE_SECONDS`).
pub const LAST_CONNECTED_THROTTLE: Duration = Duration::from_secs(60);

const DEVICE_SQL: &str = r#"SELECT c."projectId"::text AS project_id, c."iotFleetId"::text AS iot_fleet_id, c."externalId" AS external_id, c."secretKey" AS secret_key, c."isEnabled" AS is_enabled, f.name AS fleet_name FROM "IoTDeviceCredential" c LEFT JOIN "IoTFleet" f ON f._id = c."iotFleetId" AND f."deletedAt" IS NULL WHERE c._id = $1::uuid AND c."deletedAt" IS NULL LIMIT 1"#;
const STREAM_SQL: &str = r#"SELECT c."projectId"::text AS project_id, c.provider, c."isEnabled" AS is_enabled, c."streamKeyHashes" AS stream_key_hashes, c."serviceId"::text AS service_id, COALESCE(s."telemetryServiceName", s.name) AS service_name FROM "CloudConnection" c LEFT JOIN "Service" s ON s._id = c."serviceId" AND s."deletedAt" IS NULL WHERE c._id = $1::uuid AND c."deletedAt" IS NULL LIMIT 1"#;
const KEYED_CONNECTIONS_SQL: &str = r#"SELECT _id::text FROM "CloudConnection" WHERE provider IN ('aws', 'gcp') AND ("streamKeyCreatedAt" IS NOT NULL OR "streamKeyHashes" IS NOT NULL) AND "deletedAt" IS NULL ORDER BY _id ASC LIMIT $1"#;
const TELEMETRY_ALLOWED_SQL: &str = r#"SELECT p."resellerId"::text AS reseller_id, r."enableTelemetryFeatures" AS enable_telemetry_features FROM "Project" p LEFT JOIN "Reseller" r ON r._id = p."resellerId" AND r."deletedAt" IS NULL WHERE p._id = $1::uuid AND p."deletedAt" IS NULL LIMIT 1"#;
const MARK_CONNECTED_SQL: &str = r#"UPDATE "IoTDeviceCredential" SET "lastConnectedAt" = $1, "updatedAt" = CURRENT_TIMESTAMP WHERE "_id" = $2::uuid"#;

/// A cloud stream connection as kept (`CachedStreamConnection`).
#[derive(Debug, Clone)]
struct StreamConnection {
    project_id: String,
    provider: String,
    is_enabled: bool,
    service_name: Option<String>,
    key_hashes: CloudStreamKeyHashes,
}

/// What was read of a connection id, and under which generation of it.
#[derive(Debug, Clone)]
struct KeptStream {
    generation: String,
    connection: Option<StreamConnection>,
}

#[derive(Debug, Default)]
struct KeyedConnectionsState {
    ids: Option<HashSet<String>>,
    is_complete: bool,
    read_at: Option<Instant>,
}

/// Keeps the set of AWS/GCP `CloudConnection` ids that hold a stream key in memory
/// so forged or stopped connection ids are rejected without hitting Postgres
/// (`CloudStreamKeyedConnections`).
#[derive(Debug, Default)]
struct CloudStreamKeyedConnections {
    state: Mutex<KeyedConnectionsState>,
    refresh_lock: tokio::sync::Mutex<()>,
}

impl CloudStreamKeyedConnections {
    fn refresh_is_due(guard: &KeyedConnectionsState, lower: &str, now: Instant) -> bool {
        match (&guard.ids, guard.read_at) {
            (None, None) => true,
            (None, Some(read_at)) => {
                now.saturating_duration_since(read_at)
                    >= CLOUD_STREAM_KEYED_CONNECTIONS_MISS_REFRESH
            }
            (Some(ids), Some(read_at)) => {
                let age = now.saturating_duration_since(read_at);
                age >= CLOUD_STREAM_KEYED_CONNECTIONS_REFRESH
                    || (!ids.contains(lower) && age >= CLOUD_STREAM_KEYED_CONNECTIONS_MISS_REFRESH)
            }
            (Some(_), None) => true,
        }
    }

    async fn may_hold_key(&self, pool: &PgPool, connection_id: &str, now: Instant) -> bool {
        let lower = connection_id.to_ascii_lowercase();
        let needs_refresh = Self::refresh_is_due(&self.state.lock(), &lower, now);

        if needs_refresh {
            let _lock = self.refresh_lock.lock().await;
            let still_due = Self::refresh_is_due(&self.state.lock(), &lower, now);
            if still_due {
                let limit = i64::try_from(CLOUD_STREAM_MAX_KEYED_CONNECTIONS + 1).unwrap_or(50_001);
                match sqlx::query_scalar::<_, String>(KEYED_CONNECTIONS_SQL)
                    .bind(limit)
                    .fetch_all(pool)
                    .await
                {
                    Ok(rows) => {
                        let is_complete = rows.len() <= CLOUD_STREAM_MAX_KEYED_CONNECTIONS;
                        let ids: HashSet<String> = rows
                            .into_iter()
                            .take(CLOUD_STREAM_MAX_KEYED_CONNECTIONS)
                            .map(|id| id.to_ascii_lowercase())
                            .collect();
                        let mut guard = self.state.lock();
                        guard.ids = Some(ids);
                        guard.is_complete = is_complete;
                        guard.read_at = Some(now);
                    }
                    Err(err) => {
                        tracing::debug!(
                            error = %err,
                            "CloudStreamKeyedConnections: failed to read keyed connections; failing open"
                        );
                        self.state.lock().read_at = Some(now);
                    }
                }
            }
        }

        let guard = self.state.lock();
        match &guard.ids {
            Some(ids) if guard.is_complete => ids.contains(&lower),
            // Fail open when unread or capped above CLOUD_STREAM_MAX_KEYED_CONNECTIONS.
            _ => true,
        }
    }
}

#[derive(Debug, Clone, Default)]
struct TrackedCloudStreamActivity {
    seen: CloudStreamSummary,
    written_at: Option<DateTime<Utc>>,
    is_writing: bool,
}

/// Process-local throttled writer for `CloudConnection.streamSummary` (`CloudStreamActivity`).
#[derive(Debug, Default)]
struct CloudStreamActivityTracker {
    tracked: Mutex<HashMap<String, TrackedCloudStreamActivity>>,
    /// One write at a time: each reads the stored summary, merges and writes it back, so two at
    /// once would lose the first one's notes.
    writing: tokio::sync::Mutex<()>,
}

impl CloudStreamActivityTracker {
    fn note_refusal(
        self: &Arc<Self>,
        pool: PgPool,
        connection_id: &str,
        reason: CloudStreamRefusalReason,
        now: DateTime<Utc>,
    ) {
        let key = connection_id.to_ascii_lowercase();
        let at = now.to_rfc3339_opts(SecondsFormat::Millis, true);
        let delta = CloudStreamSummary {
            last_refusal: Some(CloudStreamRefusalNote {
                at,
                reason: reason.as_str().to_string(),
            }),
            ..CloudStreamSummary::default()
        };
        self.merge_and_maybe_write(pool, &key, delta, now);
    }

    fn note_delivery(
        self: &Arc<Self>,
        pool: PgPool,
        connection_id: &str,
        sightings: Vec<CloudStreamSighting>,
        now: DateTime<Utc>,
    ) {
        let key = connection_id.to_ascii_lowercase();
        let at = now.to_rfc3339_opts(SecondsFormat::Millis, true);
        let mut metric_sources = Vec::new();
        let mut log_sources = Vec::new();
        for s in sightings {
            let account_id = clamp_stream_name(&s.account_id);
            if account_id.is_empty() {
                continue;
            }
            let region = clamp_stream_name(&s.region);
            if !s.namespaces.is_empty() {
                metric_sources.push(CloudStreamMetricSource {
                    account_id: account_id.clone(),
                    region: region.clone(),
                    namespaces: merge_unique_names(
                        &s.namespaces,
                        &[],
                        CLOUD_STREAM_MAX_NAMESPACES_PER_SOURCE,
                    ),
                    last_at: at.clone(),
                    template_version: s.template_version,
                    every_metric: s.every_metric,
                });
            }
            if !s.log_groups.is_empty() {
                log_sources.push(CloudStreamLogSource {
                    account_id,
                    region,
                    log_groups: merge_unique_names(
                        &s.log_groups,
                        &[],
                        CLOUD_STREAM_MAX_LOG_GROUPS_PER_SOURCE,
                    ),
                    last_at: at.clone(),
                });
            }
        }
        metric_sources.truncate(CLOUD_STREAM_MAX_SOURCES);
        log_sources.truncate(CLOUD_STREAM_MAX_SOURCES);
        let delta = CloudStreamSummary {
            last_delivery_at: Some(at),
            metric_sources,
            log_sources,
            ..CloudStreamSummary::default()
        };
        self.merge_and_maybe_write(pool, &key, delta, now);
    }

    fn merge_and_maybe_write(
        self: &Arc<Self>,
        pool: PgPool,
        key: &str,
        delta: CloudStreamSummary,
        now: DateTime<Utc>,
    ) {
        let should_write = {
            let mut guard = self.tracked.lock();
            if !guard.contains_key(key) && guard.len() >= CLOUD_STREAM_MAX_TRACKED_CONNECTIONS {
                if let Some(evict) = guard.keys().next().cloned() {
                    guard.remove(&evict);
                }
            }
            let entry = guard.entry(key.to_string()).or_default();
            entry.seen = merge_stream_summary(&entry.seen, &delta, now);
            let due = !entry.is_writing
                && entry.written_at.is_none_or(|prev| {
                    now.signed_duration_since(prev)
                        >= ChronoDuration::from_std(CLOUD_STREAM_SUMMARY_WRITE_INTERVAL)
                            .unwrap_or_else(|_| ChronoDuration::seconds(60))
                });
            if due {
                entry.is_writing = true;
                entry.written_at = Some(now);
                Some(entry.seen.clone())
            } else {
                None
            }
        };

        if let Some(seen) = should_write {
            let tracker = Arc::clone(self);
            let conn_id = key.to_string();
            ou_runtime::requests::spawn(async move {
                {
                    let _one_at_a_time = tracker.writing.lock().await;
                    Self::write_one(&pool, &conn_id, &seen, now).await;
                }
                if let Some(entry) = tracker.tracked.lock().get_mut(&conn_id) {
                    entry.is_writing = false;
                }
            });
        }
    }

    async fn flush_all(&self, pool: &PgPool, now: DateTime<Utc>) {
        let entries: Vec<(String, CloudStreamSummary)> = self
            .tracked
            .lock()
            .iter()
            .map(|(k, v)| (k.clone(), v.seen.clone()))
            .collect();
        for (conn_id, seen) in entries {
            let _one_at_a_time = self.writing.lock().await;
            Self::write_one(pool, &conn_id, &seen, now).await;
            if let Some(entry) = self.tracked.lock().get_mut(&conn_id) {
                entry.written_at = Some(now);
            }
        }
    }

    async fn write_one(
        pool: &PgPool,
        connection_id: &str,
        seen: &CloudStreamSummary,
        now: DateTime<Utc>,
    ) {
        if !is_uuid(connection_id) {
            return;
        }
        if let Err(err) = write_merged(pool, connection_id, seen, now).await {
            tracing::warn!(
                connection_id,
                error = %err,
                "Cloud stream summary write failed"
            );
        }
    }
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
    stream_generations: CacheGenerations,
    streams: Mutex<TtlCache<KeptStream>>,
    telemetry_allowed: Mutex<TtlCache<bool>>,
    keyed_connections: CloudStreamKeyedConnections,
    stream_activity: Arc<CloudStreamActivityTracker>,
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
    /// generations of the device credentials and of the cloud streams shared
    /// on `cache` and announced on `pubsub`, and the installation's
    /// `cluster_key`.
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
                pubsub.clone(),
                keys.clock(),
            ),
            stream_generations: CacheGenerations::new(
                CLOUD_STREAM_GENERATION_NAMESPACE,
                "cloud stream connections",
                KEY_GENERATION_TTL,
                cache.clone(),
                pubsub,
                keys.clock(),
            ),
            cache,
            keys,
            devices: Mutex::new(TtlCache::new(MAX_CACHED_CREDENTIALS)),
            streams: Mutex::new(TtlCache::new(MAX_CACHED_CONNECTIONS)),
            telemetry_allowed: Mutex::new(TtlCache::new(MAX_CACHED_TELEMETRY_ALLOWED)),
            keyed_connections: CloudStreamKeyedConnections::default(),
            stream_activity: Arc::new(CloudStreamActivityTracker::default()),
            cluster_key,
            rate_limiter: Arc::new(InMemoryRpmLimiter::new()),
        }
    }

    /// The store, counting its keys' requests against their per-minute
    /// ceilings with `limiter`: the server's cache's ([`ValkeyRpmLimiter`]),
    /// where every process and every way in counts them together. Without
    /// one, the store counts its own.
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

    /// Forgets cached `is_project_telemetry_allowed` verdicts for `project_id`.
    pub fn forget_project_telemetry_allowed(&self, project_id: &str) {
        self.telemetry_allowed
            .lock()
            .delete(&project_id.to_ascii_lowercase());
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
        let kept = self.streams.lock().get(connection_id, now);
        // Reject unknown / unkeyed connection IDs without hitting Postgres (`mayHoldKey`).
        if kept.is_none()
            && !self
                .keyed_connections
                .may_hold_key(self.keys.pool(), connection_id, now)
                .await
        {
            return Ok(None);
        }
        // Its keys may have been stopped since, or it was paused or deleted, on any server.
        let generation = self.stream_generations.get(connection_id).await;
        if let Some(kept) = kept.filter(|kept| kept.generation == generation) {
            return Ok(kept.connection);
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
                service_name: row
                    .try_get::<Option<String>, _>("service_name")?
                    .filter(|s| !s.trim().is_empty()),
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
        let kept = KeptStream {
            generation,
            connection: connection.clone(),
        };
        self.streams.lock().set(connection_id, kept, ttl, now);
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

    fn refused_key_of(&self, secret: &str) -> Option<(String, String)> {
        self.keys.refused_key_of(secret)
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
        match self.lookup_cloud_stream(provider, access_key).await? {
            CloudStreamLookup::Found(conn) => Ok(Some(conn)),
            CloudStreamLookup::WrongKeyForConnection(_) | CloudStreamLookup::NotFound => Ok(None),
        }
    }

    async fn lookup_cloud_stream(
        &self,
        provider: &str,
        access_key: &str,
    ) -> Result<CloudStreamLookup, IngestionKeyError> {
        let Some(connection_id) = parse_cloud_stream_key(access_key) else {
            return Ok(CloudStreamLookup::NotFound);
        };
        let Some(connection) = self.stream_connection(&connection_id).await? else {
            return Ok(CloudStreamLookup::NotFound);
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
            return Ok(CloudStreamLookup::WrongKeyForConnection(connection_id));
        }
        Ok(CloudStreamLookup::Found(CloudStreamConnection {
            connection_id,
            project_id: connection.project_id,
            provider: connection.provider,
            access_key_sha256: key_hash,
            expected_service_account: connection.key_hashes.push_service_account,
            enabled: connection.is_enabled,
        }))
    }

    async fn is_project_telemetry_allowed(
        &self,
        project_id: &str,
    ) -> Result<bool, IngestionKeyError> {
        let lower = project_id.to_ascii_lowercase();
        let now = self.keys.clock().now();
        if let Some(allowed) = self.telemetry_allowed.lock().get(&lower, now) {
            return Ok(allowed);
        }
        let row = match sqlx::query(TELEMETRY_ALLOWED_SQL)
            .bind(project_id)
            .fetch_optional(self.keys.pool())
            .await
        {
            Ok(row) => row,
            Err(err) => {
                // Match Node's CloudStreamAuthenticator: fail open on plan read errors.
                tracing::warn!(
                    project_id,
                    error = %err,
                    "Cloud stream: whether project may take telemetry could not be read; allowing for now"
                );
                return Ok(true);
            }
        };
        let allowed = match row {
            None => false,
            Some(row) => {
                let reseller_id: Option<String> = row.try_get("reseller_id").ok().flatten();
                match reseller_id {
                    None => true,
                    Some(_) => row
                        .try_get::<Option<bool>, _>("enable_telemetry_features")
                        .ok()
                        .flatten()
                        .unwrap_or(false),
                }
            }
        };
        self.telemetry_allowed
            .lock()
            .set(&lower, allowed, POSITIVE_TTL, now);
        Ok(allowed)
    }

    async fn ensure_cloud_stream_service(
        &self,
        connection_id: &str,
    ) -> Result<Option<String>, IngestionKeyError> {
        let kept = self
            .streams
            .lock()
            .get(connection_id, self.keys.clock().now());
        if let Some(service_name) = kept.and_then(|kept| kept.connection?.service_name) {
            return Ok(Some(service_name));
        }
        let service_name = ensure_cloud_connection_service(self.keys.pool(), connection_id).await?;
        // A service made now is the connection's from here: what is kept of it is read again.
        self.streams.lock().delete(connection_id);
        Ok(service_name)
    }

    fn note_cloud_stream_refusal(&self, connection_id: &str, reason: CloudStreamRefusalReason) {
        self.stream_activity.note_refusal(
            self.keys.pool().clone(),
            connection_id,
            reason,
            Utc::now(),
        );
    }

    fn note_cloud_stream_delivery(&self, connection_id: &str, sightings: Vec<CloudStreamSighting>) {
        self.stream_activity.note_delivery(
            self.keys.pool().clone(),
            connection_id,
            sightings,
            Utc::now(),
        );
    }

    async fn flush_cloud_stream_activity(&self) {
        self.stream_activity
            .flush_all(self.keys.pool(), Utc::now())
            .await;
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

    fn cluster_key_authorization(&self) -> Arc<ClusterKeyAuthorization> {
        Arc::clone(&self.cluster_key)
    }

    fn rate_limiter(&self) -> Arc<dyn RpmRateLimiter> {
        Arc::clone(&self.rate_limiter)
    }
}
