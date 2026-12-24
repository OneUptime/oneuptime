//! Valkey-backed stores and bounded settings for Incoming Request monitors
//! (`#14207`, `#14216`):
//!
//! - [`IncomingRequestReceivedAtStore`] (Node's `IncomingRequestReceivedAtStore.ts`):
//!   records monotonic arrival timestamps at the ingest edge (`advance_if_tracked`),
//!   creates/advances markers in the worker and heartbeat sweep (`track` / `track_batch`),
//!   and tracks when the store began keeping arrivals (`get_keeping_since`) so a fresh or
//!   restarted Valkey never mass-flips heartbeat monitors offline.
//! - [`IncomingRequestLatestPayloadStore`] (Node's `IncomingRequestLatestPayloadStore.ts`):
//!   upgrade-compatibility store read by queued jobs carrying `coalescedPayloadId`.
//! - [`IncomingRequestPendingStore`] (Node's `IncomingRequestPendingStore.ts`):
//!   bounded FIFO per-monitor waiting list in Valkey (`incoming-request:pending:<hash>` and
//!   `incoming-request:pending-requests:<hash>`) with request-count and byte-size caps,
//!   skipped-request accounting (`skippedOverLimit`, `skippedOverRequestLimit`,
//!   `skippedOverByteLimit`, `skippedAfterFailures`), and per-request failure counting.

use crate::incoming_request::{from_kept_text, to_kept_text};
use chrono::{DateTime, Utc};
use fred::clients::Client;
use fred::cmd;
use fred::interfaces::{ClientLike, KeysInterface, LuaInterface};
use fred::types::Value as FredValue;
use ou_config::{ConfigWarning, EnvSource};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Bytes in one mebibyte (`BYTES_PER_MEGABYTE`).
pub const BYTES_PER_MEGABYTE: usize = 1024 * 1024;

/// Default maximum waiting requests kept per monitor
/// (`INCOMING_REQUEST_MAX_PENDING_REQUESTS_PER_MONITOR_SETTING.defaultValue`).
pub const DEFAULT_MAX_PENDING_REQUESTS_PER_MONITOR: usize = 1_000;
/// Minimum valid value for `INCOMING_REQUEST_MAX_PENDING_REQUESTS_PER_MONITOR`.
pub const MIN_MAX_PENDING_REQUESTS_PER_MONITOR: i64 = 10;
/// Maximum valid value for `INCOMING_REQUEST_MAX_PENDING_REQUESTS_PER_MONITOR`.
pub const MAX_MAX_PENDING_REQUESTS_PER_MONITOR: i64 = 100_000;

/// Default maximum waiting megabytes kept per monitor
/// (`INCOMING_REQUEST_MAX_PENDING_MEGABYTES_PER_MONITOR_SETTING.defaultValue`).
pub const DEFAULT_MAX_PENDING_MEGABYTES_PER_MONITOR: usize = 16;
/// Default maximum waiting bytes kept per monitor (`16 MiB`).
pub const DEFAULT_MAX_PENDING_BYTES_PER_MONITOR: usize =
    DEFAULT_MAX_PENDING_MEGABYTES_PER_MONITOR * BYTES_PER_MEGABYTE;
/// Minimum valid value for `INCOMING_REQUEST_MAX_PENDING_MEGABYTES_PER_MONITOR`.
pub const MIN_MAX_PENDING_MEGABYTES_PER_MONITOR: i64 = 1;
/// Maximum valid value for `INCOMING_REQUEST_MAX_PENDING_MEGABYTES_PER_MONITOR`.
pub const MAX_MAX_PENDING_MEGABYTES_PER_MONITOR: i64 = 512;

/// Default maximum requests evaluated in one `incoming-request-pending` job
/// (`INCOMING_REQUEST_MAX_REQUESTS_PER_JOB_SETTING.defaultValue`).
pub const DEFAULT_MAX_REQUESTS_PER_JOB: usize = 100;
/// Minimum valid value for `INCOMING_REQUEST_MAX_REQUESTS_PER_JOB`.
pub const MIN_MAX_REQUESTS_PER_JOB: i64 = 1;
/// Maximum valid value for `INCOMING_REQUEST_MAX_REQUESTS_PER_JOB`.
pub const MAX_MAX_REQUESTS_PER_JOB: i64 = 1_000;

/// Reads `INCOMING_REQUEST_INGEST_COALESCE_ENABLED` (default `true`).
pub fn incoming_request_ingest_coalesce_enabled(
    env: &EnvSource,
    warnings: &mut Vec<ConfigWarning>,
) -> bool {
    env.parse_switch(
        "INCOMING_REQUEST_INGEST_COALESCE_ENABLED",
        true,
        false,
        warnings,
    )
}

/// Reads `INCOMING_REQUEST_MAX_PENDING_REQUESTS_PER_MONITOR` (`10..=100000`, default `1000`)
/// and `INCOMING_REQUEST_MAX_PENDING_MEGABYTES_PER_MONITOR` (`1..=512`, default `16`).
pub fn pending_request_limits_from_env(
    env: &EnvSource,
    warnings: &mut Vec<ConfigWarning>,
) -> PendingRequestLimits {
    let max_requests = env.parse_int(
        "INCOMING_REQUEST_MAX_PENDING_REQUESTS_PER_MONITOR",
        DEFAULT_MAX_PENDING_REQUESTS_PER_MONITOR as i64,
        Some(MIN_MAX_PENDING_REQUESTS_PER_MONITOR),
        Some(MAX_MAX_PENDING_REQUESTS_PER_MONITOR),
        warnings,
    );
    let max_megabytes = env.parse_int(
        "INCOMING_REQUEST_MAX_PENDING_MEGABYTES_PER_MONITOR",
        DEFAULT_MAX_PENDING_MEGABYTES_PER_MONITOR as i64,
        Some(MIN_MAX_PENDING_MEGABYTES_PER_MONITOR),
        Some(MAX_MAX_PENDING_MEGABYTES_PER_MONITOR),
        warnings,
    );
    PendingRequestLimits {
        max_requests: usize::try_from(max_requests)
            .unwrap_or(DEFAULT_MAX_PENDING_REQUESTS_PER_MONITOR),
        max_bytes: usize::try_from(max_megabytes)
            .unwrap_or(DEFAULT_MAX_PENDING_MEGABYTES_PER_MONITOR)
            .saturating_mul(BYTES_PER_MEGABYTE),
    }
}

/// Reads `INCOMING_REQUEST_MAX_REQUESTS_PER_JOB` (`1..=1000`, default `100`).
pub fn max_requests_per_job_from_env(env: &EnvSource, warnings: &mut Vec<ConfigWarning>) -> usize {
    let raw = env.parse_int(
        "INCOMING_REQUEST_MAX_REQUESTS_PER_JOB",
        DEFAULT_MAX_REQUESTS_PER_JOB as i64,
        Some(MIN_MAX_REQUESTS_PER_JOB),
        Some(MAX_MAX_REQUESTS_PER_JOB),
        warnings,
    );
    usize::try_from(raw).unwrap_or(DEFAULT_MAX_REQUESTS_PER_JOB)
}

/// Reads `MONITOR_SWEEP_INLINE_ONLY` (default `false`).
pub fn monitor_sweep_inline_only(env: &EnvSource, warnings: &mut Vec<ConfigWarning>) -> bool {
    env.parse_switch("MONITOR_SWEEP_INLINE_ONLY", false, false, warnings)
}

fn sha256_hex(input: &[u8]) -> String {
    ou_crypto::sha256_hex(input)
}

fn fred_value_to_string(value: &FredValue) -> Option<String> {
    match value {
        FredValue::Null => None,
        FredValue::Boolean(false) => None,
        FredValue::String(s) => Some(s.to_string()),
        FredValue::Bytes(b) => Some(String::from_utf8_lossy(b).into_owned()),
        FredValue::Integer(i) => Some(i.to_string()),
        FredValue::Double(d) => Some(d.to_string()),
        _ => None,
    }
}

fn fred_value_to_i64(value: &FredValue) -> Option<i64> {
    match value {
        FredValue::Integer(i) => Some(*i),
        FredValue::Double(d) if d.is_finite() => Some(*d as i64),
        FredValue::String(s) => s.trim().parse::<i64>().ok(),
        FredValue::Bytes(b) => std::str::from_utf8(b)
            .ok()
            .and_then(|s| s.trim().parse::<i64>().ok()),
        _ => None,
    }
}

fn fred_value_to_count(value: Option<&FredValue>) -> u64 {
    value
        .and_then(fred_value_to_i64)
        .filter(|n| *n > 0)
        .and_then(|n| u64::try_from(n).ok())
        .unwrap_or(0)
}

// ============================================================================
// 1. IncomingRequestReceivedAtStore
// ============================================================================

/// Namespace matching Node's `IncomingRequestReceivedAtStore.NAMESPACE`.
pub const RECEIVED_AT_NAMESPACE: &str = "incoming-request-received-at";
/// Marker TTL in seconds (24 hours, `IncomingRequestReceivedAtStore.EXPIRES_IN_SECONDS`).
pub const RECEIVED_AT_EXPIRES_IN_SECONDS: u64 = 24 * 60 * 60;
/// Key holding when the arrival store began keeping arrivals (`KEEPING_SINCE_KEY`).
pub const RECEIVED_AT_KEEPING_SINCE_KEY: &str = "keeping-since";

/// Exact Node Lua script (`GlobalCache.setNumberIfGreater` / `trackBatch`):
/// updates `KEYS[1]` to `ARGV[1]` only if greater (or missing when `ARGV[3] != '1'`),
/// re-arming TTL `ARGV[2]` seconds, and returns the resulting stored value (or false).
const SET_NUMBER_IF_GREATER_LUA: &str = r#"
local stored = redis.call('GET', KEYS[1])
if not stored and ARGV[3] == '1' then return false end
local current = stored and tonumber(stored)
if not current or tonumber(ARGV[1]) > current then
  redis.call('SET', KEYS[1], ARGV[1], 'EX', ARGV[2])
  return ARGV[1]
end
redis.call('EXPIRE', KEYS[1], ARGV[2])
return stored
"#;

/// Exact Node `GlobalCache.setStringIfNotExistsOrExtend` semantics:
/// sets `KEYS[1] = ARGV[1]` with TTL `ARGV[2]` if absent (returning `1`),
/// otherwise refreshes TTL `ARGV[2]` and returns `0`.
const SET_IF_NOT_EXISTS_OR_EXTEND_LUA: &str = r#"
if redis.call('SET', KEYS[1], ARGV[1], 'EX', ARGV[2], 'NX') then
  return 1
end
redis.call('EXPIRE', KEYS[1], ARGV[2])
return 0
"#;

#[derive(Debug, Clone)]
struct MemoryReceivedAtEntry {
    value_ms: i64,
    expires_at: Instant,
}

#[derive(Debug, Default)]
struct MemoryReceivedAtState {
    entries: HashMap<String, MemoryReceivedAtEntry>,
    keeping_since: Option<MemoryReceivedAtEntry>,
}

#[derive(Clone)]
enum ReceivedAtBackend {
    Valkey(Client),
    Memory(Arc<Mutex<MemoryReceivedAtState>>),
}

/// Monotonic per-monitor incoming-request arrival store
/// (`IncomingRequestReceivedAtStore.ts`).
///
/// Every method is best-effort and never returns an error to callers: a Valkey
/// outage falls back to the timestamp the caller already had.
#[derive(Clone)]
pub struct IncomingRequestReceivedAtStore {
    backend: ReceivedAtBackend,
}

impl fmt::Debug for IncomingRequestReceivedAtStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.backend {
            ReceivedAtBackend::Valkey(client) => f
                .debug_struct("IncomingRequestReceivedAtStore")
                .field("backend", &"valkey")
                .field("connected", &client.is_connected())
                .finish(),
            ReceivedAtBackend::Memory(_) => f
                .debug_struct("IncomingRequestReceivedAtStore")
                .field("backend", &"memory")
                .finish(),
        }
    }
}

impl IncomingRequestReceivedAtStore {
    /// Creates a Valkey-backed arrival store.
    pub fn valkey(client: Client) -> Self {
        Self {
            backend: ReceivedAtBackend::Valkey(client),
        }
    }

    /// Creates an in-process arrival store (for single-node mode and unit tests).
    pub fn in_memory() -> Self {
        Self {
            backend: ReceivedAtBackend::Memory(Arc::new(Mutex::new(
                MemoryReceivedAtState::default(),
            ))),
        }
    }

    /// SHA-256 hex digest of the trimmed, lowercased secret key (`getKey`).
    pub fn key_hash(secret_key: &str) -> Option<String> {
        let normalized = secret_key.trim().to_ascii_lowercase();
        if normalized.is_empty() {
            return None;
        }
        Some(sha256_hex(normalized.as_bytes()))
    }

    /// Full Valkey key matching Node's `GlobalCache` naming (`${NAMESPACE}-${hash}`).
    pub fn redis_key(secret_key: &str) -> Option<String> {
        Self::key_hash(secret_key).map(|hash| format!("{RECEIVED_AT_NAMESPACE}-{hash}"))
    }

    fn keeping_since_redis_key() -> String {
        format!("{RECEIVED_AT_NAMESPACE}-{RECEIVED_AT_KEEPING_SINCE_KEY}")
    }

    /// Clamps `received_at` so it is never after `checked_at` (`getReceivedAtAsOf`).
    pub fn get_received_at_as_of(
        received_at: DateTime<Utc>,
        checked_at: DateTime<Utc>,
    ) -> DateTime<Utc> {
        if received_at > checked_at {
            checked_at
        } else {
            received_at
        }
    }

    /// Ingest edge: advances an already-tracked marker to `received_at` if newer.
    /// Never creates a key for an unknown secret and never fails callers.
    pub async fn advance_if_tracked(&self, secret_key: &str, received_at: DateTime<Utc>) {
        let Some(key) = Self::redis_key(secret_key) else {
            return;
        };
        let ms = received_at.timestamp_millis();
        match &self.backend {
            ReceivedAtBackend::Valkey(client) => {
                if !client.is_connected() {
                    return;
                }
                let res: Result<FredValue, _> = client
                    .eval(
                        SET_NUMBER_IF_GREATER_LUA,
                        vec![key],
                        vec![
                            ms.to_string(),
                            RECEIVED_AT_EXPIRES_IN_SECONDS.to_string(),
                            "1".to_string(),
                        ],
                    )
                    .await;
                if let Err(err) = res {
                    tracing::error!(
                        error = %err,
                        "Could not record the arrival of an incoming request. The heartbeat falls back to the time it is processed."
                    );
                }
            }
            ReceivedAtBackend::Memory(state) => {
                let now = Instant::now();
                let ttl = Duration::from_secs(RECEIVED_AT_EXPIRES_IN_SECONDS);
                let mut guard = state.lock();
                if let Some(entry) = guard.entries.get_mut(&key) {
                    if entry.expires_at > now {
                        if ms > entry.value_ms {
                            entry.value_ms = ms;
                        }
                        entry.expires_at = now + ttl;
                    } else {
                        guard.entries.remove(&key);
                    }
                }
            }
        }
    }

    /// Ingest edge: returns whether a trusted caller has tracked `secret_key` recently.
    pub async fn is_tracked(&self, secret_key: &str) -> bool {
        let Some(key) = Self::redis_key(secret_key) else {
            return false;
        };
        match &self.backend {
            ReceivedAtBackend::Valkey(client) => {
                if !client.is_connected() {
                    return false;
                }
                match client.get::<Option<String>, _>(key).await {
                    Ok(v) => v.is_some(),
                    Err(err) => {
                        tracing::debug!(
                            error = %err,
                            "Could not read whether an incoming request monitor's key is tracked."
                        );
                        false
                    }
                }
            }
            ReceivedAtBackend::Memory(state) => {
                let now = Instant::now();
                let mut guard = state.lock();
                match guard.entries.get(&key) {
                    Some(entry) if entry.expires_at > now => true,
                    Some(_) => {
                        guard.entries.remove(&key);
                        false
                    }
                    None => false,
                }
            }
        }
    }

    /// Worker / sweep: creates or advances the marker for `secret_key` to at least
    /// `received_at` and returns the latest arrival time known for it.
    pub async fn track(
        &self,
        secret_key: Option<&str>,
        received_at: DateTime<Utc>,
    ) -> DateTime<Utc> {
        let ms = received_at.timestamp_millis();
        let fallback = DateTime::from_timestamp_millis(ms).unwrap_or(received_at);
        let Some(key) = secret_key.and_then(Self::redis_key) else {
            return fallback;
        };
        match &self.backend {
            ReceivedAtBackend::Valkey(client) => {
                if !client.is_connected() {
                    return fallback;
                }
                let res: Result<FredValue, _> = client
                    .eval(
                        SET_NUMBER_IF_GREATER_LUA,
                        vec![key],
                        vec![
                            ms.to_string(),
                            RECEIVED_AT_EXPIRES_IN_SECONDS.to_string(),
                            "0".to_string(),
                        ],
                    )
                    .await;
                match res {
                    Ok(val) => match fred_value_to_i64(&val) {
                        Some(latest_ms) if latest_ms > ms => {
                            DateTime::from_timestamp_millis(latest_ms).unwrap_or(fallback)
                        }
                        _ => fallback,
                    },
                    Err(err) => {
                        tracing::error!(
                            error = %err,
                            "Could not read when this incoming request monitor last received a request. Falling back to the stored time."
                        );
                        fallback
                    }
                }
            }
            ReceivedAtBackend::Memory(state) => {
                let now = Instant::now();
                let ttl = Duration::from_secs(RECEIVED_AT_EXPIRES_IN_SECONDS);
                let mut guard = state.lock();
                let latest_ms = match guard.entries.get_mut(&key) {
                    Some(entry) if entry.expires_at > now => {
                        if ms > entry.value_ms {
                            entry.value_ms = ms;
                        }
                        entry.expires_at = now + ttl;
                        entry.value_ms
                    }
                    _ => {
                        guard.entries.insert(
                            key,
                            MemoryReceivedAtEntry {
                                value_ms: ms,
                                expires_at: now + ttl,
                            },
                        );
                        ms
                    }
                };
                DateTime::from_timestamp_millis(latest_ms).unwrap_or(fallback)
            }
        }
    }

    /// Pipelined batch version of [`Self::track`] for heartbeat sweeps (`trackBatch`).
    pub async fn track_batch(
        &self,
        items: &[(Option<String>, DateTime<Utc>)],
    ) -> Vec<DateTime<Utc>> {
        if items.is_empty() {
            return Vec::new();
        }
        match &self.backend {
            ReceivedAtBackend::Valkey(client) => {
                if !client.is_connected() {
                    return items
                        .iter()
                        .map(|(_, at)| {
                            DateTime::from_timestamp_millis(at.timestamp_millis()).unwrap_or(*at)
                        })
                        .collect();
                }
                let ttl_str = RECEIVED_AT_EXPIRES_IN_SECONDS.to_string();
                let futs = items.iter().map(|(secret_key, received_at)| {
                    let ms = received_at.timestamp_millis();
                    let fallback = DateTime::from_timestamp_millis(ms).unwrap_or(*received_at);
                    let key = secret_key.as_deref().and_then(Self::redis_key);
                    let client = client.clone();
                    let ttl_str = ttl_str.clone();
                    async move {
                        let Some(key) = key else {
                            return fallback;
                        };
                        let res: Result<FredValue, _> = client
                            .eval(
                                SET_NUMBER_IF_GREATER_LUA,
                                vec![key],
                                vec![ms.to_string(), ttl_str, "0".to_string()],
                            )
                            .await;
                        match res {
                            Ok(val) => match fred_value_to_i64(&val) {
                                Some(latest_ms) if latest_ms > ms => {
                                    DateTime::from_timestamp_millis(latest_ms).unwrap_or(fallback)
                                }
                                _ => fallback,
                            },
                            Err(err) => {
                                tracing::debug!(
                                    error = %err,
                                    "Could not batch-read incoming request arrival marker; falling back to stored time."
                                );
                                fallback
                            }
                        }
                    }
                });
                futures_join_all(futs).await
            }
            ReceivedAtBackend::Memory(_) => {
                let mut out = Vec::with_capacity(items.len());
                for (key, received_at) in items {
                    out.push(self.track(key.as_deref(), *received_at).await);
                }
                out
            }
        }
    }

    /// Since when the arrival store has kept every arrival, or `None` when Valkey
    /// cannot say (`getKeepingSince`).
    ///
    /// If the note is absent (brand-new or restarted Valkey), writes `now` and returns
    /// `Some(now)`. Every call refreshes the 24-hour TTL.
    pub async fn get_keeping_since(&self, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let now_ms = now.timestamp_millis();
        let now_dt = DateTime::from_timestamp_millis(now_ms)?;
        match &self.backend {
            ReceivedAtBackend::Valkey(client) => {
                if !client.is_connected() {
                    return None;
                }
                let key = Self::keeping_since_redis_key();
                let started_now: i64 = match client
                    .eval(
                        SET_IF_NOT_EXISTS_OR_EXTEND_LUA,
                        vec![key.clone()],
                        vec![
                            now_ms.to_string(),
                            RECEIVED_AT_EXPIRES_IN_SECONDS.to_string(),
                        ],
                    )
                    .await
                {
                    Ok(v) => v,
                    Err(err) => {
                        tracing::debug!(
                            error = %err,
                            "Could not read since when the incoming request arrival store has kept arrivals. Heartbeat monitors are judged as if it always had."
                        );
                        return None;
                    }
                };
                if started_now == 1 {
                    tracing::info!(
                        "The incoming request arrival store holds no arrival from before now: it is new, or its Valkey came back empty. A heartbeat monitor it has not heard from since is judged once it has kept arrivals for the monitor's heartbeat window, at most 15 minutes from now."
                    );
                    return Some(now_dt);
                }
                match client.get::<Option<String>, _>(key).await {
                    Ok(None) => Some(now_dt),
                    Ok(Some(raw)) => raw
                        .trim()
                        .parse::<i64>()
                        .ok()
                        .and_then(DateTime::from_timestamp_millis),
                    Err(err) => {
                        tracing::debug!(
                            error = %err,
                            "Could not read incoming request arrival store keeping-since timestamp."
                        );
                        None
                    }
                }
            }
            ReceivedAtBackend::Memory(state) => {
                let mono = Instant::now();
                let ttl = Duration::from_secs(RECEIVED_AT_EXPIRES_IN_SECONDS);
                let mut guard = state.lock();
                match &mut guard.keeping_since {
                    Some(entry) if entry.expires_at > mono => {
                        entry.expires_at = mono + ttl;
                        DateTime::from_timestamp_millis(entry.value_ms)
                    }
                    _ => {
                        guard.keeping_since = Some(MemoryReceivedAtEntry {
                            value_ms: now_ms,
                            expires_at: mono + ttl,
                        });
                        Some(now_dt)
                    }
                }
            }
        }
    }
}

// ============================================================================
// 2. IncomingRequestLatestPayloadStore (upgrade compatibility for coalescedPayloadId)
// ============================================================================

/// Valkey key prefix matching Node's `IncomingRequestLatestPayloadStore`.
pub const LATEST_PAYLOAD_KEY_PREFIX: &str = "incoming-request:latest-payload:";
/// Slot TTL in seconds (24 hours).
pub const LATEST_PAYLOAD_TTL_SECONDS: u64 = 24 * 60 * 60;

const LATEST_STORE_LUA: &str = r#"
redis.call('HSET', KEYS[1], 'id', ARGV[1], 'payload', ARGV[2])
redis.call('EXPIRE', KEYS[1], ARGV[3])
return 1
"#;

const LATEST_CLEAR_IF_UNCHANGED_LUA: &str = r#"
if redis.call('HGET', KEYS[1], 'id') == ARGV[1] then
  return redis.call('DEL', KEYS[1])
end
return 0
"#;

/// Slot contents returned by [`IncomingRequestLatestPayloadStore::get_latest`].
#[derive(Debug, Clone, PartialEq)]
pub struct LatestIncomingRequestPayload {
    pub payload_id: String,
    pub payload: Value,
}

#[derive(Debug, Clone)]
struct MemoryLatestSlot {
    payload_id: String,
    payload: Value,
    expires_at: Instant,
}

#[derive(Clone)]
enum LatestPayloadBackend {
    Valkey(Client),
    Memory(Arc<Mutex<HashMap<String, MemoryLatestSlot>>>),
}

/// Upgrade-compatibility latest-payload store for queued jobs carrying
/// `coalescedPayloadId` (`IncomingRequestLatestPayloadStore.ts`).
#[derive(Clone)]
pub struct IncomingRequestLatestPayloadStore {
    backend: LatestPayloadBackend,
}

impl fmt::Debug for IncomingRequestLatestPayloadStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.backend {
            LatestPayloadBackend::Valkey(client) => f
                .debug_struct("IncomingRequestLatestPayloadStore")
                .field("backend", &"valkey")
                .field("connected", &client.is_connected())
                .finish(),
            LatestPayloadBackend::Memory(_) => f
                .debug_struct("IncomingRequestLatestPayloadStore")
                .field("backend", &"memory")
                .finish(),
        }
    }
}

impl IncomingRequestLatestPayloadStore {
    /// Creates a Valkey-backed latest-payload store.
    pub fn valkey(client: Client) -> Self {
        Self {
            backend: LatestPayloadBackend::Valkey(client),
        }
    }

    /// Creates an in-process latest-payload store (for tests and single-node mode).
    pub fn in_memory() -> Self {
        Self {
            backend: LatestPayloadBackend::Memory(Arc::new(Mutex::new(HashMap::new()))),
        }
    }

    /// Exact Valkey key (`incoming-request:latest-payload:<sha256(secretKey)>`).
    pub fn redis_key(secret_key: &str) -> String {
        format!(
            "{LATEST_PAYLOAD_KEY_PREFIX}{}",
            sha256_hex(secret_key.as_bytes())
        )
    }

    /// Stores `payload` under `payload_id` for `secret_key`.
    pub async fn store(
        &self,
        secret_key: &str,
        payload_id: &str,
        payload: &Value,
    ) -> Result<(), String> {
        let key = Self::redis_key(secret_key);
        match &self.backend {
            LatestPayloadBackend::Valkey(client) => {
                if !client.is_connected() {
                    return Err(
                        "Redis not connected; cannot reach the incoming request store".to_string(),
                    );
                }
                let serialized = to_kept_text(payload).map_err(|err| err.to_string())?;
                let _: i64 = client
                    .eval(
                        LATEST_STORE_LUA,
                        vec![key],
                        vec![
                            payload_id.to_string(),
                            serialized,
                            LATEST_PAYLOAD_TTL_SECONDS.to_string(),
                        ],
                    )
                    .await
                    .map_err(|err| err.to_string())?;
                Ok(())
            }
            LatestPayloadBackend::Memory(slots) => {
                slots.lock().insert(
                    key,
                    MemoryLatestSlot {
                        payload_id: payload_id.to_string(),
                        payload: payload.clone(),
                        expires_at: Instant::now()
                            + Duration::from_secs(LATEST_PAYLOAD_TTL_SECONDS),
                    },
                );
                Ok(())
            }
        }
    }

    /// Reads the newest stored request for `secret_key`, or `Ok(None)` if empty/unreadable.
    pub async fn get_latest(
        &self,
        secret_key: &str,
    ) -> Result<Option<LatestIncomingRequestPayload>, String> {
        let key = Self::redis_key(secret_key);
        match &self.backend {
            LatestPayloadBackend::Valkey(client) => {
                if !client.is_connected() {
                    return Err(
                        "Redis not connected; cannot reach the incoming request store".to_string(),
                    );
                }
                let vals: Vec<Option<String>> = client
                    .custom(
                        cmd!("HMGET"),
                        vec![key, "id".to_string(), "payload".to_string()],
                    )
                    .await
                    .map_err(|err| err.to_string())?;
                let payload_id = vals
                    .first()
                    .and_then(|v| v.clone())
                    .filter(|s| !s.is_empty());
                let payload_json = vals
                    .get(1)
                    .and_then(|v| v.clone())
                    .filter(|s| !s.is_empty());
                let (Some(payload_id), Some(payload_json)) = (payload_id, payload_json) else {
                    return Ok(None);
                };
                match from_kept_text(&payload_json) {
                    Some(payload) => Ok(Some(LatestIncomingRequestPayload {
                        payload_id,
                        payload,
                    })),
                    None => {
                        tracing::error!(
                            "IncomingRequestLatestPayloadStore: the stored incoming request is not a JSON object. It is skipped."
                        );
                        Ok(None)
                    }
                }
            }
            LatestPayloadBackend::Memory(slots) => {
                let now = Instant::now();
                let mut guard = slots.lock();
                match guard.get(&key) {
                    Some(slot) if slot.expires_at > now => Ok(Some(LatestIncomingRequestPayload {
                        payload_id: slot.payload_id.clone(),
                        payload: slot.payload.clone(),
                    })),
                    Some(_) => {
                        guard.remove(&key);
                        Ok(None)
                    }
                    None => Ok(None),
                }
            }
        }
    }

    /// Clears the slot only if it still holds `payload_id`. Best-effort; never errors.
    pub async fn clear_if_unchanged(&self, secret_key: &str, payload_id: &str) -> bool {
        let key = Self::redis_key(secret_key);
        match &self.backend {
            LatestPayloadBackend::Valkey(client) => {
                if !client.is_connected() {
                    return false;
                }
                match client
                    .eval::<i64, _, _, _>(
                        LATEST_CLEAR_IF_UNCHANGED_LUA,
                        vec![key],
                        vec![payload_id.to_string()],
                    )
                    .await
                {
                    Ok(res) => res == 1,
                    Err(err) => {
                        tracing::warn!(
                            error = %err,
                            "IncomingRequestLatestPayloadStore: could not clear an evaluated incoming request. It expires on its own."
                        );
                        false
                    }
                }
            }
            LatestPayloadBackend::Memory(slots) => {
                let mut guard = slots.lock();
                if guard
                    .get(&key)
                    .is_some_and(|slot| slot.payload_id == payload_id)
                {
                    guard.remove(&key);
                    true
                } else {
                    false
                }
            }
        }
    }
}

// ============================================================================
// 3. IncomingRequestPendingStore
// ============================================================================

/// Valkey list key prefix (`incoming-request:pending:<hash>`).
pub const PENDING_LIST_KEY_PREFIX: &str = "incoming-request:pending:";
/// Valkey hash key prefix (`incoming-request:pending-requests:<hash>`).
pub const PENDING_REQUESTS_KEY_PREFIX: &str = "incoming-request:pending-requests:";
/// TTL in seconds (24 hours).
pub const PENDING_TTL_SECONDS: u64 = 24 * 60 * 60;

/// Per-monitor waiting list limits (`PendingRequestLimits`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingRequestLimits {
    pub max_requests: usize,
    pub max_bytes: usize,
}

impl Default for PendingRequestLimits {
    fn default() -> Self {
        Self {
            max_requests: DEFAULT_MAX_PENDING_REQUESTS_PER_MONITOR,
            max_bytes: DEFAULT_MAX_PENDING_BYTES_PER_MONITOR,
        }
    }
}

/// Counts of skipped requests awaiting mention in the monitor's next evaluation log
/// (`SkippedIncomingRequests`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkippedIncomingRequests {
    pub over_limit: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub over_request_limit: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_limit: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub over_byte_limit: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub byte_limit: Option<u64>,
    pub after_failures: u64,
}

impl SkippedIncomingRequests {
    /// Whether any skipped requests need to be reported.
    pub fn has_any(&self) -> bool {
        self.over_limit > 0 || self.after_failures > 0
    }
}

/// Result of pushing a request into [`IncomingRequestPendingStore`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PushedIncomingRequest {
    pub waiting: u64,
    pub skipped: u64,
    pub skipped_over_request_limit: u64,
    pub skipped_over_byte_limit: u64,
}

/// A waiting request peeked from [`IncomingRequestPendingStore`].
#[derive(Debug, Clone, PartialEq)]
pub struct PendingIncomingRequest {
    pub request_id: String,
    pub payload: Value,
    pub failures: u64,
    pub waiting: u64,
    pub skipped: SkippedIncomingRequests,
}

const PENDING_PUSH_LUA: &str = r#"
local function forgetRequest(id)
  local size = redis.call('HSTRLEN', KEYS[2], id)
  if size > 0 then redis.call('HINCRBY', KEYS[2], 'bytes', -size) end
  redis.call('HDEL', KEYS[2], id, 'failures:' .. id)
end
redis.call('RPUSH', KEYS[1], ARGV[1])
redis.call('HSET', KEYS[2], ARGV[1], ARGV[2])
local bytes = redis.call('HINCRBY', KEYS[2], 'bytes', string.len(ARGV[2]))
local waiting = redis.call('LLEN', KEYS[1])
local maxRequests = tonumber(ARGV[3])
local maxBytes = tonumber(ARGV[4])
local skipped = 0
local skippedOverRequestLimit = 0
local skippedOverByteLimit = 0
while waiting > 2 and (waiting > maxRequests or bytes > maxBytes) do
  if waiting > maxRequests then
    skippedOverRequestLimit = skippedOverRequestLimit + 1
  else
    skippedOverByteLimit = skippedOverByteLimit + 1
  end
  local oldest = redis.call('LPOP', KEYS[1])
  local skippedId = redis.call('LPOP', KEYS[1])
  redis.call('LPUSH', KEYS[1], oldest)
  forgetRequest(skippedId)
  bytes = tonumber(redis.call('HGET', KEYS[2], 'bytes') or '0')
  waiting = waiting - 1
  skipped = skipped + 1
end
if skipped > 0 then
  if redis.call('HEXISTS', KEYS[2], 'skippedOverLimit') == 0 then
    redis.call('HDEL', KEYS[2], 'skippedOverRequestLimit', 'skippedOverByteLimit', 'requestLimit', 'byteLimit')
  end
  redis.call('HINCRBY', KEYS[2], 'skippedOverLimit', skipped)
end
if skippedOverRequestLimit > 0 then
  redis.call('HINCRBY', KEYS[2], 'skippedOverRequestLimit', skippedOverRequestLimit)
  redis.call('HSET', KEYS[2], 'requestLimit', ARGV[3])
end
if skippedOverByteLimit > 0 then
  redis.call('HINCRBY', KEYS[2], 'skippedOverByteLimit', skippedOverByteLimit)
  redis.call('HSET', KEYS[2], 'byteLimit', ARGV[4])
end
redis.call('EXPIRE', KEYS[1], ARGV[5])
redis.call('EXPIRE', KEYS[2], ARGV[5])
return {waiting, skipped, skippedOverRequestLimit, skippedOverByteLimit}
"#;

const PENDING_PEEK_LUA: &str = r#"
local function deleteWhenDone()
  if redis.call('LLEN', KEYS[1]) == 0 then
    local notes = redis.call('HMGET', KEYS[2], 'skippedOverLimit', 'skippedAfterFailures')
    if not notes[1] and not notes[2] then redis.call('DEL', KEYS[2]) end
  end
end
local lost = 0
while true do
  local id = redis.call('LINDEX', KEYS[1], tonumber(ARGV[1]))
  local notes = redis.call('HMGET', KEYS[2], 'skippedOverLimit', 'skippedAfterFailures', 'skippedOverRequestLimit', 'skippedOverByteLimit', 'requestLimit', 'byteLimit')
  if not id then
    deleteWhenDone()
    return {false, false, false, 0, notes[1], notes[2], lost, notes[3], notes[4], notes[5], notes[6]}
  end
  local values = redis.call('HMGET', KEYS[2], id, 'failures:' .. id)
  if values[1] then
    return {id, values[1], values[2], redis.call('LLEN', KEYS[1]), notes[1], notes[2], lost, notes[3], notes[4], notes[5], notes[6]}
  end
  redis.call('LREM', KEYS[1], 1, id)
  redis.call('HDEL', KEYS[2], 'failures:' .. id)
  lost = lost + 1
end
"#;

const PENDING_REMOVE_LUA: &str = r#"
local function deleteWhenDone()
  if redis.call('LLEN', KEYS[1]) == 0 then
    local notes = redis.call('HMGET', KEYS[2], 'skippedOverLimit', 'skippedAfterFailures')
    if not notes[1] and not notes[2] then redis.call('DEL', KEYS[2]) end
  end
end
local function forgetRequest(id)
  local size = redis.call('HSTRLEN', KEYS[2], id)
  if size > 0 then redis.call('HINCRBY', KEYS[2], 'bytes', -size) end
  redis.call('HDEL', KEYS[2], id, 'failures:' .. id)
end
local removed = redis.call('LREM', KEYS[1], 1, ARGV[1])
forgetRequest(ARGV[1])
if removed > 0 and ARGV[2] == '1' then
  redis.call('HINCRBY', KEYS[2], 'skippedAfterFailures', 1)
end
deleteWhenDone()
return removed
"#;

const PENDING_REMOVE_THROUGH_LUA: &str = r#"
local function deleteWhenDone()
  if redis.call('LLEN', KEYS[1]) == 0 then
    local notes = redis.call('HMGET', KEYS[2], 'skippedOverLimit', 'skippedAfterFailures')
    if not notes[1] and not notes[2] then redis.call('DEL', KEYS[2]) end
  end
end
local function forgetRequest(id)
  local size = redis.call('HSTRLEN', KEYS[2], id)
  if size > 0 then redis.call('HINCRBY', KEYS[2], 'bytes', -size) end
  redis.call('HDEL', KEYS[2], id, 'failures:' .. id)
end
local ids = redis.call('LRANGE', KEYS[1], 0, -1)
local through = 0
for index, id in ipairs(ids) do
  if id == ARGV[1] then through = index break end
end
for index = 1, through do
  forgetRequest(redis.call('LPOP', KEYS[1]))
end
deleteWhenDone()
return through
"#;

const PENDING_COUNT_FAILURE_LUA: &str = r#"
if redis.call('HEXISTS', KEYS[2], ARGV[1]) == 0 then return 0 end
return redis.call('HINCRBY', KEYS[2], 'failures:' .. ARGV[1], 1)
"#;

const PENDING_ACKNOWLEDGE_SKIPPED_LUA: &str = r#"
local function deleteWhenDone()
  if redis.call('LLEN', KEYS[1]) == 0 then
    local notes = redis.call('HMGET', KEYS[2], 'skippedOverLimit', 'skippedAfterFailures')
    if not notes[1] and not notes[2] then redis.call('DEL', KEYS[2]) end
  end
end
local fields = {'skippedOverLimit', 'skippedAfterFailures', 'skippedOverRequestLimit', 'skippedOverByteLimit'}
for index, field in ipairs(fields) do
  local said = tonumber(ARGV[index])
  if said and said > 0 then
    local left = redis.call('HINCRBY', KEYS[2], field, -said)
    if left <= 0 then redis.call('HDEL', KEYS[2], field) end
  end
end
if redis.call('HEXISTS', KEYS[2], 'skippedOverLimit') == 0 then
  redis.call('HDEL', KEYS[2], 'skippedOverRequestLimit', 'skippedOverByteLimit')
end
if redis.call('HEXISTS', KEYS[2], 'skippedOverRequestLimit') == 0 then
  redis.call('HDEL', KEYS[2], 'requestLimit')
end
if redis.call('HEXISTS', KEYS[2], 'skippedOverByteLimit') == 0 then
  redis.call('HDEL', KEYS[2], 'byteLimit')
end
deleteWhenDone()
return 1
"#;

#[derive(Debug, Default)]
struct MemoryPendingMonitor {
    ids: VecDeque<String>,
    payloads: HashMap<String, String>,
    failures: HashMap<String, u64>,
    bytes: usize,
    skipped_over_limit: u64,
    skipped_after_failures: u64,
    skipped_over_request_limit: u64,
    skipped_over_byte_limit: u64,
    request_limit: Option<u64>,
    byte_limit: Option<u64>,
    expires_at: Option<Instant>,
}

impl MemoryPendingMonitor {
    fn is_expired(&self, now: Instant) -> bool {
        self.expires_at.is_some_and(|exp| exp <= now)
    }

    fn forget_request(&mut self, id: &str) {
        if let Some(payload) = self.payloads.remove(id) {
            self.bytes = self.bytes.saturating_sub(payload.len());
        }
        self.failures.remove(id);
    }

    fn skipped(&self) -> SkippedIncomingRequests {
        normalize_skipped(
            self.skipped_over_limit,
            self.skipped_after_failures,
            self.skipped_over_request_limit,
            self.skipped_over_byte_limit,
            self.request_limit.unwrap_or(0),
            self.byte_limit.unwrap_or(0),
        )
    }

    fn is_empty_and_clean(&self) -> bool {
        self.ids.is_empty() && self.skipped_over_limit == 0 && self.skipped_after_failures == 0
    }
}

#[derive(Clone)]
enum PendingBackend {
    Valkey(Client),
    Memory(Arc<Mutex<HashMap<String, MemoryPendingMonitor>>>),
}

/// Bounded FIFO per-monitor waiting list for incoming requests
/// (`IncomingRequestPendingStore.ts`).
#[derive(Clone)]
pub struct IncomingRequestPendingStore {
    backend: PendingBackend,
    default_limits: PendingRequestLimits,
}

impl fmt::Debug for IncomingRequestPendingStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.backend {
            PendingBackend::Valkey(client) => f
                .debug_struct("IncomingRequestPendingStore")
                .field("backend", &"valkey")
                .field("connected", &client.is_connected())
                .field("default_limits", &self.default_limits)
                .finish(),
            PendingBackend::Memory(_) => f
                .debug_struct("IncomingRequestPendingStore")
                .field("backend", &"memory")
                .field("default_limits", &self.default_limits)
                .finish(),
        }
    }
}

impl IncomingRequestPendingStore {
    /// Creates a Valkey-backed pending store with `default_limits`.
    pub fn valkey(client: Client, default_limits: PendingRequestLimits) -> Self {
        Self {
            backend: PendingBackend::Valkey(client),
            default_limits,
        }
    }

    /// Creates an in-process pending store (for single-node mode and unit tests).
    pub fn in_memory(default_limits: PendingRequestLimits) -> Self {
        Self {
            backend: PendingBackend::Memory(Arc::new(Mutex::new(HashMap::new()))),
            default_limits,
        }
    }

    /// SHA-256 hex digest of `secret_key` as sent (exact match to Node `getSecretKeyHash`).
    pub fn get_secret_key_hash(secret_key: &str) -> String {
        sha256_hex(secret_key.as_bytes())
    }

    /// Valkey list key (`incoming-request:pending:<hash>`).
    pub fn get_list_key(secret_key_hash: &str) -> String {
        format!("{PENDING_LIST_KEY_PREFIX}{secret_key_hash}")
    }

    /// Valkey hash key (`incoming-request:pending-requests:<hash>`).
    pub fn get_requests_key(secret_key_hash: &str) -> String {
        format!("{PENDING_REQUESTS_KEY_PREFIX}{secret_key_hash}")
    }

    /// Configured default limits.
    pub fn default_limits(&self) -> PendingRequestLimits {
        self.default_limits
    }

    /// Pushes `payload` behind the monitor's waiting requests, skipping the oldest waiting
    /// past `limits` while keeping index 0 (in-flight) and the newly pushed item.
    pub async fn push(
        &self,
        secret_key: &str,
        request_id: &str,
        payload: &Value,
        limits: Option<PendingRequestLimits>,
    ) -> Result<PushedIncomingRequest, String> {
        let hash = Self::get_secret_key_hash(secret_key);
        let limits = limits.unwrap_or(self.default_limits);
        let serialized = to_kept_text(payload).map_err(|err| err.to_string())?;
        match &self.backend {
            PendingBackend::Valkey(client) => {
                if !client.is_connected() {
                    return Err(
                        "Redis is not connected, so waiting incoming requests cannot be kept or read."
                            .to_string(),
                    );
                }
                let reply: FredValue = client
                    .eval(
                        PENDING_PUSH_LUA,
                        vec![Self::get_list_key(&hash), Self::get_requests_key(&hash)],
                        vec![
                            request_id.to_string(),
                            serialized,
                            limits.max_requests.to_string(),
                            limits.max_bytes.to_string(),
                            PENDING_TTL_SECONDS.to_string(),
                        ],
                    )
                    .await
                    .map_err(|err| err.to_string())?;
                let items = match reply {
                    FredValue::Array(arr) => arr,
                    _ => Vec::new(),
                };
                Ok(PushedIncomingRequest {
                    waiting: fred_value_to_count(items.first()),
                    skipped: fred_value_to_count(items.get(1)),
                    skipped_over_request_limit: fred_value_to_count(items.get(2)),
                    skipped_over_byte_limit: fred_value_to_count(items.get(3)),
                })
            }
            PendingBackend::Memory(map) => {
                let now = Instant::now();
                let mut guard = map.lock();
                let entry = guard.entry(hash).or_default();
                if entry.is_expired(now) {
                    *entry = MemoryPendingMonitor::default();
                }
                entry.ids.push_back(request_id.to_string());
                entry.bytes = entry.bytes.saturating_add(serialized.len());
                entry.payloads.insert(request_id.to_string(), serialized);

                let mut skipped: u64 = 0;
                let mut over_req: u64 = 0;
                let mut over_bytes: u64 = 0;
                while entry.ids.len() > 2
                    && (entry.ids.len() > limits.max_requests || entry.bytes > limits.max_bytes)
                {
                    if entry.ids.len() > limits.max_requests {
                        over_req += 1;
                    } else {
                        over_bytes += 1;
                    }
                    if let (Some(oldest), Some(skipped_id)) =
                        (entry.ids.pop_front(), entry.ids.pop_front())
                    {
                        entry.ids.push_front(oldest);
                        entry.forget_request(&skipped_id);
                        skipped += 1;
                    } else {
                        break;
                    }
                }
                if skipped > 0 {
                    if entry.skipped_over_limit == 0 {
                        entry.skipped_over_request_limit = 0;
                        entry.skipped_over_byte_limit = 0;
                        entry.request_limit = None;
                        entry.byte_limit = None;
                    }
                    entry.skipped_over_limit += skipped;
                }
                if over_req > 0 {
                    entry.skipped_over_request_limit += over_req;
                    entry.request_limit = Some(limits.max_requests as u64);
                }
                if over_bytes > 0 {
                    entry.skipped_over_byte_limit += over_bytes;
                    entry.byte_limit = Some(limits.max_bytes as u64);
                }
                entry.expires_at = Some(now + Duration::from_secs(PENDING_TTL_SECONDS));
                Ok(PushedIncomingRequest {
                    waiting: entry.ids.len() as u64,
                    skipped,
                    skipped_over_request_limit: over_req,
                    skipped_over_byte_limit: over_bytes,
                })
            }
        }
    }

    /// Peeks the oldest waiting request (`index = 0`).
    pub async fn peek_oldest(
        &self,
        secret_key_hash: &str,
    ) -> Result<Option<PendingIncomingRequest>, String> {
        self.peek(secret_key_hash, 0).await
    }

    /// Peeks the newest waiting request (`index = -1`).
    pub async fn peek_newest(
        &self,
        secret_key_hash: &str,
    ) -> Result<Option<PendingIncomingRequest>, String> {
        self.peek(secret_key_hash, -1).await
    }

    /// Reads skipped counters without peeking a request (`getSkipped`).
    pub async fn get_skipped(
        &self,
        secret_key_hash: &str,
    ) -> Result<SkippedIncomingRequests, String> {
        match &self.backend {
            PendingBackend::Valkey(client) => {
                if !client.is_connected() {
                    return Err(
                        "Redis is not connected, so waiting incoming requests cannot be kept or read."
                            .to_string(),
                    );
                }
                let notes: Vec<FredValue> = client
                    .custom(
                        cmd!("HMGET"),
                        vec![
                            Self::get_requests_key(secret_key_hash),
                            "skippedOverLimit".to_string(),
                            "skippedAfterFailures".to_string(),
                            "skippedOverRequestLimit".to_string(),
                            "skippedOverByteLimit".to_string(),
                            "requestLimit".to_string(),
                            "byteLimit".to_string(),
                        ],
                    )
                    .await
                    .map_err(|err| err.to_string())?;
                Ok(normalize_skipped(
                    fred_value_to_count(notes.first()),
                    fred_value_to_count(notes.get(1)),
                    fred_value_to_count(notes.get(2)),
                    fred_value_to_count(notes.get(3)),
                    fred_value_to_count(notes.get(4)),
                    fred_value_to_count(notes.get(5)),
                ))
            }
            PendingBackend::Memory(map) => {
                let now = Instant::now();
                let mut guard = map.lock();
                if let Some(entry) = guard.get(secret_key_hash) {
                    if !entry.is_expired(now) {
                        return Ok(entry.skipped());
                    }
                    guard.remove(secret_key_hash);
                }
                Ok(SkippedIncomingRequests::default())
            }
        }
    }

    /// Removes one request once evaluated (`remove`).
    pub async fn remove(&self, secret_key_hash: &str, request_id: &str) -> Result<bool, String> {
        self.run_remove(secret_key_hash, request_id, false).await
    }

    /// Removes a request that failed `MAX_ATTEMPTS_PER_REQUEST` times and increments
    /// `skippedAfterFailures` (`skipAfterFailures`).
    pub async fn skip_after_failures(
        &self,
        secret_key_hash: &str,
        request_id: &str,
    ) -> Result<bool, String> {
        self.run_remove(secret_key_hash, request_id, true).await
    }

    /// Removes every request from oldest through `request_id` (`removeThrough`).
    pub async fn remove_through(
        &self,
        secret_key_hash: &str,
        request_id: &str,
    ) -> Result<u64, String> {
        match &self.backend {
            PendingBackend::Valkey(client) => {
                if !client.is_connected() {
                    return Err(
                        "Redis is not connected, so waiting incoming requests cannot be kept or read."
                            .to_string(),
                    );
                }
                let removed: i64 = client
                    .eval(
                        PENDING_REMOVE_THROUGH_LUA,
                        vec![
                            Self::get_list_key(secret_key_hash),
                            Self::get_requests_key(secret_key_hash),
                        ],
                        vec![request_id.to_string()],
                    )
                    .await
                    .map_err(|err| err.to_string())?;
                Ok(u64::try_from(removed).unwrap_or(0))
            }
            PendingBackend::Memory(map) => {
                let now = Instant::now();
                let mut guard = map.lock();
                let Some(entry) = guard.get_mut(secret_key_hash) else {
                    return Ok(0);
                };
                if entry.is_expired(now) {
                    guard.remove(secret_key_hash);
                    return Ok(0);
                }
                let Some(pos) = entry.ids.iter().position(|id| id == request_id) else {
                    return Ok(0);
                };
                let count = pos + 1;
                for _ in 0..count {
                    if let Some(id) = entry.ids.pop_front() {
                        entry.forget_request(&id);
                    }
                }
                if entry.is_empty_and_clean() {
                    guard.remove(secret_key_hash);
                }
                Ok(count as u64)
            }
        }
    }

    /// Increments and returns failure count for `request_id`, or `0` if no longer waiting.
    pub async fn count_failure(
        &self,
        secret_key_hash: &str,
        request_id: &str,
    ) -> Result<u64, String> {
        match &self.backend {
            PendingBackend::Valkey(client) => {
                if !client.is_connected() {
                    return Err(
                        "Redis is not connected, so waiting incoming requests cannot be kept or read."
                            .to_string(),
                    );
                }
                let count: i64 = client
                    .eval(
                        PENDING_COUNT_FAILURE_LUA,
                        vec![
                            Self::get_list_key(secret_key_hash),
                            Self::get_requests_key(secret_key_hash),
                        ],
                        vec![request_id.to_string()],
                    )
                    .await
                    .map_err(|err| err.to_string())?;
                Ok(u64::try_from(count).unwrap_or(0))
            }
            PendingBackend::Memory(map) => {
                let now = Instant::now();
                let mut guard = map.lock();
                let Some(entry) = guard.get_mut(secret_key_hash) else {
                    return Ok(0);
                };
                if entry.is_expired(now) {
                    guard.remove(secret_key_hash);
                    return Ok(0);
                }
                if !entry.payloads.contains_key(request_id) {
                    return Ok(0);
                }
                let next = entry.failures.entry(request_id.to_string()).or_insert(0);
                *next += 1;
                Ok(*next)
            }
        }
    }

    /// Subtracts reported skipped counts (`acknowledgeSkipped`). Best-effort; never errors.
    pub async fn acknowledge_skipped(
        &self,
        secret_key_hash: &str,
        skipped: &SkippedIncomingRequests,
    ) {
        if !skipped.has_any() {
            return;
        }
        match &self.backend {
            PendingBackend::Valkey(client) => {
                if !client.is_connected() {
                    return;
                }
                let res: Result<i64, _> = client
                    .eval(
                        PENDING_ACKNOWLEDGE_SKIPPED_LUA,
                        vec![
                            Self::get_list_key(secret_key_hash),
                            Self::get_requests_key(secret_key_hash),
                        ],
                        vec![
                            skipped.over_limit.to_string(),
                            skipped.after_failures.to_string(),
                            skipped.over_request_limit.unwrap_or(0).to_string(),
                            skipped.over_byte_limit.unwrap_or(0).to_string(),
                        ],
                    )
                    .await;
                if let Err(err) = res {
                    tracing::warn!(
                        error = %err,
                        "IncomingRequestPendingStore: could not mark skipped incoming requests as reported. They are reported again."
                    );
                }
            }
            PendingBackend::Memory(map) => {
                let mut guard = map.lock();
                let Some(entry) = guard.get_mut(secret_key_hash) else {
                    return;
                };
                entry.skipped_over_limit =
                    entry.skipped_over_limit.saturating_sub(skipped.over_limit);
                entry.skipped_after_failures = entry
                    .skipped_after_failures
                    .saturating_sub(skipped.after_failures);
                entry.skipped_over_request_limit = entry
                    .skipped_over_request_limit
                    .saturating_sub(skipped.over_request_limit.unwrap_or(0));
                entry.skipped_over_byte_limit = entry
                    .skipped_over_byte_limit
                    .saturating_sub(skipped.over_byte_limit.unwrap_or(0));
                if entry.skipped_over_limit == 0 {
                    entry.skipped_over_request_limit = 0;
                    entry.skipped_over_byte_limit = 0;
                }
                if entry.skipped_over_request_limit == 0 {
                    entry.request_limit = None;
                }
                if entry.skipped_over_byte_limit == 0 {
                    entry.byte_limit = None;
                }
                if entry.is_empty_and_clean() {
                    guard.remove(secret_key_hash);
                }
            }
        }
    }

    /// Returns whether at least one request is still waiting (`hasPending`).
    pub async fn has_pending(&self, secret_key_hash: &str) -> Result<bool, String> {
        match &self.backend {
            PendingBackend::Valkey(client) => {
                if !client.is_connected() {
                    return Err(
                        "Redis is not connected, so waiting incoming requests cannot be kept or read."
                            .to_string(),
                    );
                }
                let len: i64 = client
                    .custom(cmd!("LLEN"), vec![Self::get_list_key(secret_key_hash)])
                    .await
                    .map_err(|err| err.to_string())?;
                Ok(len > 0)
            }
            PendingBackend::Memory(map) => {
                let now = Instant::now();
                let mut guard = map.lock();
                if let Some(entry) = guard.get(secret_key_hash) {
                    if !entry.is_expired(now) {
                        return Ok(!entry.ids.is_empty());
                    }
                    guard.remove(secret_key_hash);
                }
                Ok(false)
            }
        }
    }

    async fn run_remove(
        &self,
        secret_key_hash: &str,
        request_id: &str,
        count_as_skipped: bool,
    ) -> Result<bool, String> {
        match &self.backend {
            PendingBackend::Valkey(client) => {
                if !client.is_connected() {
                    return Err(
                        "Redis is not connected, so waiting incoming requests cannot be kept or read."
                            .to_string(),
                    );
                }
                let removed: i64 = client
                    .eval(
                        PENDING_REMOVE_LUA,
                        vec![
                            Self::get_list_key(secret_key_hash),
                            Self::get_requests_key(secret_key_hash),
                        ],
                        vec![
                            request_id.to_string(),
                            if count_as_skipped { "1" } else { "0" }.to_string(),
                        ],
                    )
                    .await
                    .map_err(|err| err.to_string())?;
                Ok(removed == 1)
            }
            PendingBackend::Memory(map) => {
                let now = Instant::now();
                let mut guard = map.lock();
                let Some(entry) = guard.get_mut(secret_key_hash) else {
                    return Ok(false);
                };
                if entry.is_expired(now) {
                    guard.remove(secret_key_hash);
                    return Ok(false);
                }
                let removed = if let Some(pos) = entry.ids.iter().position(|id| id == request_id) {
                    entry.ids.remove(pos);
                    true
                } else {
                    false
                };
                entry.forget_request(request_id);
                if removed && count_as_skipped {
                    entry.skipped_after_failures += 1;
                }
                if entry.is_empty_and_clean() {
                    guard.remove(secret_key_hash);
                }
                Ok(removed)
            }
        }
    }

    async fn peek(
        &self,
        secret_key_hash: &str,
        index: i64,
    ) -> Result<Option<PendingIncomingRequest>, String> {
        loop {
            let candidate: Option<(String, String, u64, u64, SkippedIncomingRequests)> = match &self
                .backend
            {
                PendingBackend::Valkey(client) => {
                    if !client.is_connected() {
                        return Err(
                                "Redis is not connected, so waiting incoming requests cannot be kept or read."
                                    .to_string(),
                            );
                    }
                    let reply: FredValue = client
                        .eval(
                            PENDING_PEEK_LUA,
                            vec![
                                Self::get_list_key(secret_key_hash),
                                Self::get_requests_key(secret_key_hash),
                            ],
                            vec![index.to_string()],
                        )
                        .await
                        .map_err(|err| err.to_string())?;
                    let items = match reply {
                        FredValue::Array(arr) => arr,
                        _ => Vec::new(),
                    };
                    let lost = fred_value_to_count(items.get(6));
                    if lost > 0 {
                        tracing::error!(
                                "IncomingRequestPendingStore: {lost} waiting incoming request(s) of a monitor were lost from Redis before they were evaluated."
                            );
                    }
                    let id = items.first().and_then(fred_value_to_string);
                    let payload_json = items.get(1).and_then(fred_value_to_string);
                    match (id, payload_json) {
                        (Some(id), Some(payload_json)) => {
                            let failures = fred_value_to_count(items.get(2));
                            let waiting = fred_value_to_count(items.get(3));
                            let skipped = normalize_skipped(
                                fred_value_to_count(items.get(4)),
                                fred_value_to_count(items.get(5)),
                                fred_value_to_count(items.get(7)),
                                fred_value_to_count(items.get(8)),
                                fred_value_to_count(items.get(9)),
                                fred_value_to_count(items.get(10)),
                            );
                            Some((id, payload_json, failures, waiting, skipped))
                        }
                        _ => None,
                    }
                }
                PendingBackend::Memory(map) => {
                    let now = Instant::now();
                    let mut guard = map.lock();
                    let Some(entry) = guard.get_mut(secret_key_hash) else {
                        return Ok(None);
                    };
                    if entry.is_expired(now) {
                        guard.remove(secret_key_hash);
                        return Ok(None);
                    }
                    let mut found = None;
                    while !entry.ids.is_empty() {
                        let id = if index < 0 {
                            entry.ids.back().cloned()
                        } else {
                            entry.ids.front().cloned()
                        };
                        let Some(id) = id else {
                            break;
                        };
                        if let Some(payload_json) = entry.payloads.get(&id).cloned() {
                            let failures = entry.failures.get(&id).copied().unwrap_or(0);
                            let waiting = entry.ids.len() as u64;
                            let skipped = entry.skipped();
                            found = Some((id, payload_json, failures, waiting, skipped));
                            break;
                        }
                        if let Some(pos) = entry.ids.iter().position(|x| x == &id) {
                            entry.ids.remove(pos);
                        }
                        entry.failures.remove(&id);
                    }
                    if entry.is_empty_and_clean() {
                        guard.remove(secret_key_hash);
                    }
                    found
                }
            };

            let Some((request_id, payload_json, failures, waiting, skipped)) = candidate else {
                return Ok(None);
            };
            if let Some(payload) = from_kept_text(&payload_json) {
                return Ok(Some(PendingIncomingRequest {
                    request_id,
                    payload,
                    failures,
                    waiting,
                    skipped,
                }));
            }
            tracing::error!(
                "IncomingRequestPendingStore: a waiting incoming request is not a JSON object. It is skipped."
            );
            let _ = self.skip_after_failures(secret_key_hash, &request_id).await;
        }
    }
}

fn normalize_skipped(
    over_limit: u64,
    after_failures: u64,
    raw_over_request_limit: u64,
    raw_over_byte_limit: u64,
    request_limit: u64,
    byte_limit: u64,
) -> SkippedIncomingRequests {
    let over_request_limit = if request_limit > 0 {
        over_limit.min(raw_over_request_limit)
    } else {
        0
    };
    let over_byte_limit = if byte_limit > 0 {
        over_limit
            .saturating_sub(over_request_limit)
            .min(raw_over_byte_limit)
    } else {
        0
    };
    SkippedIncomingRequests {
        over_limit,
        over_request_limit: (over_request_limit > 0).then_some(over_request_limit),
        request_limit: (over_request_limit > 0).then_some(request_limit),
        over_byte_limit: (over_byte_limit > 0).then_some(over_byte_limit),
        byte_limit: (over_byte_limit > 0).then_some(byte_limit),
        after_failures,
    }
}

/// Runs an iterator of futures concurrently without needing the `futures` crate in `ou-monitor`.
async fn futures_join_all<I, F, T>(iter: I) -> Vec<T>
where
    I: IntoIterator<Item = F>,
    F: std::future::Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    let handles: Vec<tokio::task::JoinHandle<T>> =
        iter.into_iter().map(|f| tokio::spawn(f)).collect();
    let mut out = Vec::with_capacity(handles.len());
    for handle in handles {
        if let Ok(val) = handle.await {
            out.push(val);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration as ChronoDuration;
    use serde_json::json;
    use uuid::Uuid;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn env_parsers_enforce_bounds_and_defaults() {
        let env = EnvSource::new();
        let mut warnings = Vec::new();
        assert!(incoming_request_ingest_coalesce_enabled(
            &env,
            &mut warnings
        ));
        assert!(!monitor_sweep_inline_only(&env, &mut warnings));
        assert_eq!(
            pending_request_limits_from_env(&env, &mut warnings),
            PendingRequestLimits::default()
        );
        assert_eq!(
            max_requests_per_job_from_env(&env, &mut warnings),
            DEFAULT_MAX_REQUESTS_PER_JOB
        );
        assert!(warnings.is_empty());

        let custom = EnvSource::from_pairs([
            ("INCOMING_REQUEST_INGEST_COALESCE_ENABLED", "false"),
            ("MONITOR_SWEEP_INLINE_ONLY", "true"),
            ("INCOMING_REQUEST_MAX_PENDING_REQUESTS_PER_MONITOR", "5000"),
            ("INCOMING_REQUEST_MAX_PENDING_MEGABYTES_PER_MONITOR", "64"),
            ("INCOMING_REQUEST_MAX_REQUESTS_PER_JOB", "250"),
        ]);
        let mut w2 = Vec::new();
        assert!(!incoming_request_ingest_coalesce_enabled(&custom, &mut w2));
        assert!(monitor_sweep_inline_only(&custom, &mut w2));
        assert_eq!(
            pending_request_limits_from_env(&custom, &mut w2),
            PendingRequestLimits {
                max_requests: 5000,
                max_bytes: 64 * BYTES_PER_MEGABYTE,
            }
        );
        assert_eq!(max_requests_per_job_from_env(&custom, &mut w2), 250);
        assert!(w2.is_empty());

        let out_of_range = EnvSource::from_pairs([
            ("INCOMING_REQUEST_MAX_PENDING_REQUESTS_PER_MONITOR", "9"),
            ("INCOMING_REQUEST_MAX_PENDING_MEGABYTES_PER_MONITOR", "999"),
            ("INCOMING_REQUEST_MAX_REQUESTS_PER_JOB", "0"),
        ]);
        let mut w3 = Vec::new();
        assert_eq!(
            pending_request_limits_from_env(&out_of_range, &mut w3),
            PendingRequestLimits::default()
        );
        assert_eq!(
            max_requests_per_job_from_env(&out_of_range, &mut w3),
            DEFAULT_MAX_REQUESTS_PER_JOB
        );
        assert_eq!(w3.len(), 3);
    }

    async fn exercise_received_at_store(store: IncomingRequestReceivedAtStore) -> TestResult {
        let key = format!("key-{}", Uuid::new_v4());
        let t0 = DateTime::from_timestamp_millis(1_700_000_000_000).ok_or("t0")?;
        let t1 = t0 + ChronoDuration::seconds(30);
        let t2 = t0 + ChronoDuration::seconds(60);

        // Untracked key is not created by advance_if_tracked.
        assert!(!store.is_tracked(&key).await);
        store.advance_if_tracked(&key, t1).await;
        assert!(!store.is_tracked(&key).await);

        // track creates the marker; case-insensitive lookup matches it.
        assert_eq!(store.track(Some(&key), t0).await, t0);
        assert!(store.is_tracked(&key.to_ascii_uppercase()).await);

        // advance_if_tracked advances forward, never backward.
        store
            .advance_if_tracked(&key.to_ascii_uppercase(), t2)
            .await;
        assert_eq!(store.track(Some(&key), t1).await, t2);

        // track_batch returns latest for tracked key and fallback for untracked.
        let key2 = format!("key2-{}", Uuid::new_v4());
        let batch = store
            .track_batch(&[(Some(key.clone()), t0), (Some(key2.clone()), t1)])
            .await;
        assert_eq!(batch, vec![t2, t1]);
        assert!(store.is_tracked(&key2).await);

        // get_received_at_as_of clamps future clock skew.
        assert_eq!(
            IncomingRequestReceivedAtStore::get_received_at_as_of(t2, t1),
            t1
        );
        assert_eq!(
            IncomingRequestReceivedAtStore::get_received_at_as_of(t0, t1),
            t0
        );

        // get_keeping_since returns a timestamp (newly recorded or already present).
        let since = store.get_keeping_since(t1).await;
        assert!(since.is_some());
        Ok(())
    }

    async fn exercise_latest_payload_store(store: IncomingRequestLatestPayloadStore) -> TestResult {
        let key = format!("latest-{}", Uuid::new_v4());
        assert!(store.get_latest(&key).await?.is_none());

        store
            .store(&key, "p1", &json!({ "secretKey": key, "seq": 1 }))
            .await?;
        let got = store.get_latest(&key).await?.ok_or("p1")?;
        assert_eq!(got.payload_id, "p1");
        assert_eq!(got.payload["seq"], 1);

        // Replace with p2; clearing p1 must NOT delete p2.
        store
            .store(&key, "p2", &json!({ "secretKey": key, "seq": 2 }))
            .await?;
        assert!(!store.clear_if_unchanged(&key, "p1").await);
        let still = store.get_latest(&key).await?.ok_or("p2 still present")?;
        assert_eq!(still.payload_id, "p2");

        // Clearing p2 succeeds and empties the slot.
        assert!(store.clear_if_unchanged(&key, "p2").await);
        assert!(store.get_latest(&key).await?.is_none());

        let deep = deepest_request();
        store.store(&key, "p3", &deep).await?;
        let got = store.get_latest(&key).await?.ok_or("p3")?;
        assert_eq!(got.payload["requestBody"], deep["requestBody"]);
        Ok(())
    }

    /// A request is kept as Node's servers keep it, and its body's fields stay in the order they
    /// were sent (#17101).
    #[test]
    fn a_kept_request_has_its_bodys_fields_in_the_order_they_were_sent() -> TestResult {
        let body = r#"{"status":"failed","job":"nightly","result":{"files":12,"bytes":0}}"#;
        let queued = json!({ "secretKey": "k", "requestBodyText": body });
        let kept = to_kept_text(&queued)?;
        assert_eq!(kept, format!(r#"{{"requestBody":{body},"secretKey":"k"}}"#));

        let read = from_kept_text(&kept).ok_or("a request")?;
        assert_eq!(read["requestBodyText"], body);
        assert_eq!(read["requestBody"]["result"]["files"], 12);
        assert_eq!(to_kept_text(&read)?, kept);
        let of_text = json!({ "requestBody": "down" });
        assert_eq!(from_kept_text(&to_kept_text(&of_text)?), Some(of_text));
        assert_eq!(from_kept_text("[1]"), None);
        Ok(())
    }

    /// A request whose body nests as deep as a request's JSON is read, kept
    /// with what else is known of it, one level further down (#16911).
    fn deepest_request() -> Value {
        let body = (0..127).fold(json!(1), |inner, _| json!({ "a": inner }));
        json!({ "requestBody": body })
    }

    async fn exercise_pending_store(store: IncomingRequestPendingStore) -> TestResult {
        let key = format!("pending-{}", Uuid::new_v4());
        let hash = IncomingRequestPendingStore::get_secret_key_hash(&key);
        assert!(!store.has_pending(&hash).await?);

        // Enforce max_requests = 3: pushing 5 requests keeps oldest (#1, in-flight),
        // skips #2 and #3, and keeps #4 and #5!
        let req_limits = PendingRequestLimits {
            max_requests: 3,
            max_bytes: 1024 * 1024,
        };
        for i in 1..=5 {
            let pushed = store
                .push(
                    &key,
                    &format!("r{i}"),
                    &json!({ "secretKey": key, "seq": i }),
                    Some(req_limits),
                )
                .await?;
            if i <= 3 {
                assert_eq!(pushed.skipped, 0);
            } else {
                assert_eq!(pushed.skipped, 1);
                assert_eq!(pushed.skipped_over_request_limit, 1);
                assert_eq!(pushed.skipped_over_byte_limit, 0);
            }
        }
        assert!(store.has_pending(&hash).await?);

        // Oldest is r1, with 2 requests skipped over request limit 3.
        let oldest = store.peek_oldest(&hash).await?.ok_or("r1")?;
        assert_eq!(oldest.request_id, "r1");
        assert_eq!(oldest.waiting, 3);
        assert_eq!(oldest.skipped.over_limit, 2);
        assert_eq!(oldest.skipped.over_request_limit, Some(2));
        assert_eq!(oldest.skipped.request_limit, Some(3));
        assert_eq!(oldest.skipped.after_failures, 0);

        // Newest is r5.
        let newest = store.peek_newest(&hash).await?.ok_or("r5")?;
        assert_eq!(newest.request_id, "r5");

        // Acknowledge skipped and remove r1 -> next oldest is r4 with 0 skipped.
        store.acknowledge_skipped(&hash, &oldest.skipped).await;
        assert!(store.remove(&hash, "r1").await?);
        let next = store.peek_oldest(&hash).await?.ok_or("r4")?;
        assert_eq!(next.request_id, "r4");
        assert!(!next.skipped.has_any());

        // Count failures and skip after 3 failures -> r5 sees after_failures = 1.
        assert_eq!(store.count_failure(&hash, "r4").await?, 1);
        assert_eq!(store.count_failure(&hash, "r4").await?, 2);
        assert_eq!(store.count_failure(&hash, "r4").await?, 3);
        assert!(store.skip_after_failures(&hash, "r4").await?);
        let r5 = store.peek_oldest(&hash).await?.ok_or("r5 after skip")?;
        assert_eq!(r5.request_id, "r5");
        assert_eq!(r5.skipped.after_failures, 1);

        // remove_through clears through r5 and acknowledge clears skipped notes.
        assert_eq!(store.remove_through(&hash, "r5").await?, 1);
        store.acknowledge_skipped(&hash, &r5.skipped).await;
        assert!(!store.has_pending(&hash).await?);
        assert!(!store.get_skipped(&hash).await?.has_any());

        // Byte-limit skipping keeps index 0 and newest, attributing to byteLimit.
        let byte_key = format!("pending-bytes-{}", Uuid::new_v4());
        let byte_hash = IncomingRequestPendingStore::get_secret_key_hash(&byte_key);
        let byte_limits = PendingRequestLimits {
            max_requests: 100,
            max_bytes: 250,
        };
        let big = "x".repeat(120);
        for i in 1..=3 {
            store
                .push(
                    &byte_key,
                    &format!("b{i}"),
                    &json!({ "secretKey": byte_key, "pad": big, "seq": i }),
                    Some(byte_limits),
                )
                .await?;
        }
        let b_oldest = store.peek_oldest(&byte_hash).await?.ok_or("b1")?;
        assert_eq!(b_oldest.request_id, "b1");
        assert_eq!(b_oldest.waiting, 2);
        assert_eq!(b_oldest.skipped.over_limit, 1);
        assert_eq!(b_oldest.skipped.over_byte_limit, Some(1));
        assert_eq!(b_oldest.skipped.byte_limit, Some(250));
        assert_eq!(store.remove_through(&byte_hash, "b3").await?, 2);
        store
            .acknowledge_skipped(&byte_hash, &b_oldest.skipped)
            .await;

        let deep = deepest_request();
        store.push(&key, "deep", &deep, None).await?;
        let waiting = store.peek_oldest(&hash).await?.ok_or("deep")?;
        assert_eq!(waiting.payload["requestBody"], deep["requestBody"]);
        assert!(store.remove(&hash, "deep").await?);
        Ok(())
    }

    #[tokio::test]
    async fn in_memory_stores_match_node_semantics() -> TestResult {
        exercise_received_at_store(IncomingRequestReceivedAtStore::in_memory()).await?;
        exercise_latest_payload_store(IncomingRequestLatestPayloadStore::in_memory()).await?;
        exercise_pending_store(IncomingRequestPendingStore::in_memory(
            PendingRequestLimits::default(),
        ))
        .await?;
        Ok(())
    }

    #[tokio::test]
    async fn live_valkey_stores_match_node_lua_semantics() -> TestResult {
        let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
            return Ok(());
        };
        let backend = ou_cache::ValkeyCacheBackend::connect(&url).await?;
        let client = backend.client().clone();
        exercise_received_at_store(IncomingRequestReceivedAtStore::valkey(client.clone())).await?;
        exercise_latest_payload_store(IncomingRequestLatestPayloadStore::valkey(client.clone()))
            .await?;
        exercise_pending_store(IncomingRequestPendingStore::valkey(
            client,
            PendingRequestLimits::default(),
        ))
        .await?;
        Ok(())
    }

    #[tokio::test]
    async fn fred_value_helpers_and_blank_keys_cover_edge_branches() {
        assert_eq!(fred_value_to_string(&FredValue::Null), None);
        assert_eq!(fred_value_to_string(&FredValue::Boolean(false)), None);
        assert_eq!(
            fred_value_to_string(&FredValue::String("hi".into())).as_deref(),
            Some("hi")
        );
        assert_eq!(
            fred_value_to_string(&FredValue::Bytes(b"by".to_vec().into())).as_deref(),
            Some("by")
        );
        assert_eq!(
            fred_value_to_string(&FredValue::Integer(42)).as_deref(),
            Some("42")
        );
        assert_eq!(
            fred_value_to_string(&FredValue::Double(3.5)).as_deref(),
            Some("3.5")
        );
        assert_eq!(fred_value_to_string(&FredValue::Array(Vec::new())), None);

        assert_eq!(fred_value_to_i64(&FredValue::Integer(7)), Some(7));
        assert_eq!(fred_value_to_i64(&FredValue::Double(9.2)), Some(9));
        assert_eq!(fred_value_to_i64(&FredValue::Double(f64::NAN)), None);
        assert_eq!(
            fred_value_to_i64(&FredValue::String(" 11 ".into())),
            Some(11)
        );
        assert_eq!(
            fred_value_to_i64(&FredValue::Bytes(b" 13 ".to_vec().into())),
            Some(13)
        );
        assert_eq!(fred_value_to_i64(&FredValue::Null), None);
        assert_eq!(fred_value_to_count(Some(&FredValue::Integer(-5))), 0);
        assert_eq!(fred_value_to_count(Some(&FredValue::Integer(5))), 5);

        let mem = IncomingRequestReceivedAtStore::in_memory();
        let now = Utc::now();
        assert!(IncomingRequestReceivedAtStore::key_hash("   ").is_none());
        mem.advance_if_tracked("   ", now).await;
        assert!(!mem.is_tracked("   ").await);
        assert_eq!(
            mem.track(None, now).await,
            DateTime::from_timestamp_millis(now.timestamp_millis()).unwrap_or(now)
        );
        let batch = mem.track_batch(&[(None, now)]).await;
        assert_eq!(batch.len(), 1);

        let pend = IncomingRequestPendingStore::in_memory(PendingRequestLimits::default());
        let h = IncomingRequestPendingStore::get_secret_key_hash("k-rm");
        let _ = pend.push("k-rm", "id1", &json!({"a":1}), None).await;
        let _ = pend.push("k-rm", "id2", &json!({"a":2}), None).await;
        let _ = pend.count_failure(&h, "id2").await;
        let _ = pend.remove(&h, "id2").await;
        let _ = pend.remove_through(&h, "missing").await;

        // Expired in-memory entries on ReceivedAtStore
        if let ReceivedAtBackend::Memory(ref state) = mem.backend {
            let mut g = state.lock();
            let past = Instant::now() - Duration::from_secs(5);
            let k = IncomingRequestReceivedAtStore::redis_key("exp-k").unwrap_or_default();
            g.entries.insert(
                k,
                MemoryReceivedAtEntry {
                    value_ms: now.timestamp_millis() - 5_000,
                    expires_at: past,
                },
            );
            g.keeping_since = Some(MemoryReceivedAtEntry {
                value_ms: now.timestamp_millis() - 5_000,
                expires_at: past,
            });
        }
        mem.advance_if_tracked("exp-k", now).await;
        if let ReceivedAtBackend::Memory(ref state) = mem.backend {
            let mut g = state.lock();
            let past = Instant::now() - Duration::from_secs(5);
            let k = IncomingRequestReceivedAtStore::redis_key("exp-k2").unwrap_or_default();
            g.entries.insert(
                k,
                MemoryReceivedAtEntry {
                    value_ms: now.timestamp_millis() - 5_000,
                    expires_at: past,
                },
            );
        }
        assert!(!mem.is_tracked("exp-k2").await);
        assert!(mem.get_keeping_since(now).await.is_some());

        // Disconnected Valkey client exercises all fail-open `!client.is_connected()` branches
        let disc = Client::new(fred::prelude::Config::default(), None, None, None);
        let vk_rec = IncomingRequestReceivedAtStore::valkey(disc.clone());
        vk_rec.advance_if_tracked("k1", now).await;
        assert!(!vk_rec.is_tracked("k1").await);
        let _ = vk_rec.track(Some("k1"), now).await;
        let _ = vk_rec.track_batch(&[(Some("k1".to_string()), now)]).await;
        assert!(vk_rec.get_keeping_since(now).await.is_none());

        let vk_lat = IncomingRequestLatestPayloadStore::valkey(disc.clone());
        assert!(vk_lat.store("k1", "id1", &json!({})).await.is_err());
        assert!(vk_lat.get_latest("k1").await.is_err());
        assert!(!vk_lat.clear_if_unchanged("k1", "id1").await);

        let vk_pend = IncomingRequestPendingStore::valkey(disc, PendingRequestLimits::default());
        assert!(vk_pend.push("k1", "id1", &json!({}), None).await.is_err());
        assert!(vk_pend.peek_oldest("h1").await.is_err());
        assert!(vk_pend.peek_newest("h1").await.is_err());
        assert!(vk_pend.remove("h1", "id1").await.is_err());
        assert!(vk_pend.skip_after_failures("h1", "id1").await.is_err());
        assert!(vk_pend.remove_through("h1", "id1").await.is_err());
        assert!(vk_pend.count_failure("h1", "id1").await.is_err());
        assert!(vk_pend.has_pending("h1").await.is_err());
        vk_pend
            .acknowledge_skipped(
                "h1",
                &SkippedIncomingRequests {
                    over_limit: 1,
                    after_failures: 1,
                    ..SkippedIncomingRequests::default()
                },
            )
            .await;
    }
}
