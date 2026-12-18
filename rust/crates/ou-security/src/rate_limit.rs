//! Dual-backend fixed-window rate limiter (`InMemoryRateLimitStore` default +
//! HA `CacheRateLimitStore` backed by `ou-cache`), dual-tier IPv4 + IPv6 `/64`
//! accounting, all 8 dedicated OneUptime rate limiters, and `WrongClusterKeyLimit`.

use crate::client_ip::{get_ipv6_network_rate_limit, ClientIpResolver, RateLimitClient};
use crate::node_env::{parse_int, parse_whole_number, Least};
use crate::node_text::{is_hyphenated_uuid, js_trim};
use crate::valkey_counters;
use crate::wrong_key_limit::{
    count_different_wrong_keys, WrongKeyLimitSpec, WrongKeyRefusal, WRONG_KEY_COUNT_TIMEOUT,
};
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Request, Response, StatusCode};
use axum::middleware::Next;
use axum::response::IntoResponse;
use axum::Json;
use ou_cache::{CacheBackend, CacheError, DistributedLock};
use ou_config::EnvSource;
use ou_runtime::app_metrics::access::{
    count_rate_limit_refusal, count_rate_limit_unavailable, RateLimitGranularity,
};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use thiserror::Error;

/// Fixed-window TTL multiplier so boundary requests never observe a prematurely evicted key.
pub const RATE_LIMIT_TTL_MULTIPLIER: u64 = 2;

/// Maximum sanitized key segment length for caller-influenced segments.
pub const MAX_KEY_SEGMENT_LENGTH: usize = 64;

/// Errors returned by a `RateLimitStore` backend.
#[derive(Debug, Error)]
pub enum RateLimitStoreError {
    /// Underlying cache/store transport or serialization error.
    #[error("rate limit store unavailable: {0}")]
    Unavailable(String),
}

impl From<CacheError> for RateLimitStoreError {
    fn from(err: CacheError) -> Self {
        Self::Unavailable(err.to_string())
    }
}

/// Clock source for deterministic testing and production wall-clock timestamps.
pub trait Clock: Send + Sync + std::fmt::Debug {
    /// Current UNIX epoch timestamp in milliseconds.
    fn now_ms(&self) -> u64;
}

/// Real wall-clock implementation backed by `SystemTime::now()`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or(0)
    }
}

/// Controllable clock for unit and integration tests.
#[derive(Debug)]
pub struct ManualClock {
    now_ms: AtomicU64,
}

impl ManualClock {
    /// Creates a manual clock initialized to `initial_ms`.
    pub fn new(initial_ms: u64) -> Self {
        Self {
            now_ms: AtomicU64::new(initial_ms),
        }
    }

    /// Advances the clock by `delta_ms` milliseconds.
    pub fn advance_ms(&self, delta_ms: u64) {
        self.now_ms.fetch_add(delta_ms, Ordering::SeqCst);
    }

    /// Sets the clock to an exact millisecond timestamp.
    pub fn set_ms(&self, value_ms: u64) {
        self.now_ms.store(value_ms, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> u64 {
        self.now_ms.load(Ordering::SeqCst)
    }
}

/// Outcome of an atomic distinct-value check-and-add (`DIFFERENT_VALUES_SCRIPT` parity).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DistinctRefusal {
    /// Within both address and IPv6 `/64` limits.
    Allowed,
    /// Per-address distinct value limit exceeded.
    Address {
        /// `true` only on the request whose value first crossed the limit.
        first_in_window: bool,
    },
    /// IPv6 `/64` aggregate distinct value limit exceeded.
    Ipv6Network {
        /// `true` only on the request whose value first crossed the limit.
        first_in_window: bool,
    },
}

/// Pluggable atomic rate-limit counter store.
#[async_trait]
pub trait RateLimitStore: Send + Sync + std::fmt::Debug {
    /// Returns the current wall-clock timestamp in milliseconds used by this store.
    fn now_ms(&self) -> u64;

    /// Reads the current counter value without modifying it (`0` if absent or expired).
    async fn get_count(&self, key: &str) -> Result<u64, RateLimitStoreError>;

    /// Atomically increments `key` by `delta`, setting TTL = `ttl_seconds` ONLY when
    /// the key is newly created (never sliding the expiry forward on subsequent increments).
    async fn increment_by(
        &self,
        key: &str,
        delta: u64,
        ttl_seconds: u64,
    ) -> Result<u64, RateLimitStoreError>;

    /// Atomically decrements `key` by `delta` (clamped at 0) for rollback/uncount.
    async fn decrement_by(
        &self,
        key: &str,
        delta: u64,
        ttl_seconds: u64,
    ) -> Result<u64, RateLimitStoreError>;

    /// Atomically checks and optionally adds `value` to distinct-value sets for an address
    /// and optional IPv6 `/64` network (exact parity with `DIFFERENT_VALUES_SCRIPT`).
    async fn check_and_add_distinct(
        &self,
        address_key: &str,
        network_key: Option<&str>,
        value: Option<&str>,
        address_limit: u64,
        network_limit: u64,
        ttl_seconds: u64,
    ) -> Result<DistinctRefusal, RateLimitStoreError>;

    /// Atomically claims `key` for `ttl_seconds`, holding `value`, if it does not already
    /// exist (or expired): `SET key value EX ttl NX` on Valkey, as Node's
    /// `GlobalCache.setStringIfNotExists`. Returns `Ok(true)` on first claim and `Ok(false)`
    /// on duplicate/replay.
    async fn claim_once(
        &self,
        key: &str,
        value: &str,
        ttl_seconds: u64,
    ) -> Result<bool, RateLimitStoreError>;
}

// ============================================================================
// Single-Node Default: In-Memory Store (Zero Valkey Required)
// ============================================================================

#[derive(Debug, Clone)]
struct CounterEntry {
    count: u64,
    expires_at_ms: u64,
}

#[derive(Debug, Clone)]
struct DistinctSetEntry {
    values: HashSet<String>,
    expires_at_ms: u64,
}

/// Zero-Valkey single-node in-memory `RateLimitStore` using fixed non-sliding expiries.
#[derive(Debug)]
pub struct InMemoryRateLimitStore {
    clock: Arc<dyn Clock>,
    counters: Mutex<HashMap<String, CounterEntry>>,
    distinct_sets: Mutex<HashMap<String, DistinctSetEntry>>,
    claims: Mutex<HashMap<String, u64>>,
}

impl Default for InMemoryRateLimitStore {
    fn default() -> Self {
        Self::new()
    }
}

impl InMemoryRateLimitStore {
    /// Creates a new in-memory store backed by the system clock.
    pub fn new() -> Self {
        Self::with_clock(Arc::new(SystemClock))
    }

    /// Creates a new in-memory store with a custom clock (ideal for deterministic tests).
    pub fn with_clock(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            counters: Mutex::new(HashMap::new()),
            distinct_sets: Mutex::new(HashMap::new()),
            claims: Mutex::new(HashMap::new()),
        }
    }

    /// Returns the stored expiry timestamp in milliseconds for `key`, if live (for testing).
    pub fn counter_expires_at_ms(&self, key: &str) -> Option<u64> {
        let now = self.clock.now_ms();
        self.counters
            .lock()
            .get(key)
            .filter(|e| e.expires_at_ms > now)
            .map(|e| e.expires_at_ms)
    }
}

#[async_trait]
impl RateLimitStore for InMemoryRateLimitStore {
    fn now_ms(&self) -> u64 {
        self.clock.now_ms()
    }

    async fn get_count(&self, key: &str) -> Result<u64, RateLimitStoreError> {
        let now = self.clock.now_ms();
        let mut guard = self.counters.lock();
        if let Some(entry) = guard.get(key) {
            if entry.expires_at_ms > now {
                return Ok(entry.count);
            }
            guard.remove(key);
        }
        Ok(0)
    }

    async fn increment_by(
        &self,
        key: &str,
        delta: u64,
        ttl_seconds: u64,
    ) -> Result<u64, RateLimitStoreError> {
        let now = self.clock.now_ms();
        let ttl_ms = ttl_seconds.saturating_mul(1000).max(1);
        let mut guard = self.counters.lock();
        if let Some(entry) = guard.get_mut(key) {
            if entry.expires_at_ms > now {
                entry.count = entry.count.saturating_add(delta);
                // Fixed window: never slide `expires_at_ms` forward!
                return Ok(entry.count);
            }
        }
        let entry = CounterEntry {
            count: delta,
            expires_at_ms: now.saturating_add(ttl_ms),
        };
        guard.insert(key.to_string(), entry);
        Ok(delta)
    }

    async fn decrement_by(
        &self,
        key: &str,
        delta: u64,
        ttl_seconds: u64,
    ) -> Result<u64, RateLimitStoreError> {
        let now = self.clock.now_ms();
        let ttl_ms = ttl_seconds.saturating_mul(1000).max(1);
        let mut guard = self.counters.lock();
        if let Some(entry) = guard.get_mut(key) {
            if entry.expires_at_ms > now {
                entry.count = entry.count.saturating_sub(delta);
                return Ok(entry.count);
            }
        }
        guard.insert(
            key.to_string(),
            CounterEntry {
                count: 0,
                expires_at_ms: now.saturating_add(ttl_ms),
            },
        );
        Ok(0)
    }

    async fn check_and_add_distinct(
        &self,
        address_key: &str,
        network_key: Option<&str>,
        value: Option<&str>,
        address_limit: u64,
        network_limit: u64,
        ttl_seconds: u64,
    ) -> Result<DistinctRefusal, RateLimitStoreError> {
        let now = self.clock.now_ms();
        let ttl_ms = ttl_seconds.saturating_mul(1000).max(1);
        let mut guard = self.distinct_sets.lock();

        // 1. Check /64 set first before adding anything.
        if let Some(net_key) = network_key {
            let net_len = live_distinct_len(&mut guard, net_key, now);
            if net_len > network_limit {
                return Ok(DistinctRefusal::Ipv6Network {
                    first_in_window: false,
                });
            }
        }

        // 2. Check address set before adding anything.
        let addr_len = live_distinct_len(&mut guard, address_key, now);
        if addr_len > address_limit {
            return Ok(DistinctRefusal::Address {
                first_in_window: false,
            });
        }

        let Some(val) = value else {
            return Ok(DistinctRefusal::Allowed);
        };
        if val.is_empty() {
            return Err(RateLimitStoreError::Unavailable(
                "An empty value cannot be counted as a different one".to_string(),
            ));
        }

        // 3. Add to address set; only add to /64 if address remains within its own limit.
        let new_addr_len = insert_distinct_value(&mut guard, address_key, val, now, ttl_ms);
        if new_addr_len > address_limit {
            return Ok(DistinctRefusal::Address {
                first_in_window: true,
            });
        }

        if let Some(net_key) = network_key {
            let new_net_len = insert_distinct_value(&mut guard, net_key, val, now, ttl_ms);
            if new_net_len > network_limit {
                return Ok(DistinctRefusal::Ipv6Network {
                    first_in_window: true,
                });
            }
        }

        Ok(DistinctRefusal::Allowed)
    }

    async fn claim_once(
        &self,
        key: &str,
        _value: &str,
        ttl_seconds: u64,
    ) -> Result<bool, RateLimitStoreError> {
        let now = self.clock.now_ms();
        let ttl_ms = ttl_seconds.saturating_mul(1000).max(1);
        let mut guard = self.claims.lock();
        if let Some(&exp) = guard.get(key) {
            if exp > now {
                return Ok(false);
            }
        }
        guard.insert(key.to_string(), now.saturating_add(ttl_ms));
        Ok(true)
    }
}

fn live_distinct_len(guard: &mut HashMap<String, DistinctSetEntry>, key: &str, now_ms: u64) -> u64 {
    if let Some(entry) = guard.get(key) {
        if entry.expires_at_ms > now_ms {
            return u64::try_from(entry.values.len()).unwrap_or(u64::MAX);
        }
        guard.remove(key);
    }
    0
}

fn insert_distinct_value(
    guard: &mut HashMap<String, DistinctSetEntry>,
    key: &str,
    value: &str,
    now_ms: u64,
    ttl_ms: u64,
) -> u64 {
    // A set whose window has ended is dropped first, so the value opens a new one.
    live_distinct_len(guard, key, now_ms);
    let entry = guard
        .entry(key.to_string())
        .or_insert_with(|| DistinctSetEntry {
            values: HashSet::new(),
            expires_at_ms: now_ms.saturating_add(ttl_ms),
        });
    entry.values.insert(value.to_string());
    u64::try_from(entry.values.len()).unwrap_or(u64::MAX)
}

// ============================================================================
// Multi-Replica HA Backend: `ou-cache` (`CacheBackend` + `DistributedLock`)
// ============================================================================

#[derive(Debug, Serialize, Deserialize)]
struct StoredCounter {
    count: u64,
    expires_at_ms: u64,
}

impl StoredCounter {
    /// The JSON the cache holds. Written through `serde_json::Value`, whose text
    /// cannot fail, rather than `to_string` on the struct, whose signature can.
    fn encode(&self) -> String {
        serde_json::json!({ "count": self.count, "expires_at_ms": self.expires_at_ms }).to_string()
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct StoredDistinctSet {
    values: Vec<String>,
    expires_at_ms: u64,
}

impl StoredDistinctSet {
    /// The JSON the cache holds (see [`StoredCounter::encode`]).
    fn encode(&self) -> String {
        serde_json::json!({ "values": self.values, "expires_at_ms": self.expires_at_ms })
            .to_string()
    }
}

/// Multi-replica HA `RateLimitStore` backed by `ou-cache` (`LocalCacheBackend` or
/// `ValkeyCacheBackend`). Preserves fixed-window TTLs (`2 * window_seconds` set only
/// on initial key creation, never slid forward on subsequent increments).
///
/// On Valkey its keys are Node's (see `valkey_counters`): integer counters, sets of the
/// different values, `SET NX EX` claims, so Node's replicas and these count together. On
/// any other backend, which only this process reads, it keeps entries of its own.
pub struct CacheRateLimitStore {
    cache: Arc<dyn CacheBackend>,
    lock: Option<Arc<dyn DistributedLock>>,
    /// Valkey's client, when the backend is Valkey.
    valkey: Option<fred::clients::Client>,
    clock: Arc<dyn Clock>,
    local_gate: tokio::sync::Mutex<()>,
}

impl std::fmt::Debug for CacheRateLimitStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CacheRateLimitStore")
            .field("has_distributed_lock", &self.lock.is_some())
            .field("on_valkey", &self.valkey.is_some())
            .finish()
    }
}

impl CacheRateLimitStore {
    /// Creates an HA store from a backend implementing both `CacheBackend` and
    /// `DistributedLock` (such as `ou_cache::LocalCacheBackend` or `ou_cache::ValkeyCacheBackend`).
    /// A `ValkeyCacheBackend` is counted on as Node counts.
    pub fn new<B>(backend: Arc<B>) -> Self
    where
        B: CacheBackend + DistributedLock + 'static,
    {
        let valkey = backend.as_valkey().map(|valkey| valkey.client().clone());
        let cache: Arc<dyn CacheBackend> = backend.clone();
        let lock: Arc<dyn DistributedLock> = backend;
        Self {
            cache,
            lock: Some(lock),
            valkey,
            clock: Arc::new(SystemClock),
            local_gate: tokio::sync::Mutex::new(()),
        }
    }

    /// Creates a store backed solely by a `CacheBackend` (useful for custom mocks). A
    /// `ValkeyCacheBackend` is counted on as Node counts; any other keeps entries of its own.
    pub fn from_cache(cache: Arc<dyn CacheBackend>) -> Self {
        let valkey = cache.as_valkey().map(|valkey| valkey.client().clone());
        Self {
            cache,
            lock: None,
            valkey,
            clock: Arc::new(SystemClock),
            local_gate: tokio::sync::Mutex::new(()),
        }
    }

    /// Overrides the clock source for deterministic testing.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    async fn acquire_mutation_lock(
        &self,
        key: &str,
    ) -> Result<Option<ou_cache::LockLease>, RateLimitStoreError> {
        let Some(ref lock) = self.lock else {
            return Ok(None);
        };
        let lock_key = format!("rl-lock:{key}");
        for _ in 0..20 {
            if let Some(lease) = lock.acquire(&lock_key, Duration::from_secs(2)).await? {
                return Ok(Some(lease));
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        Err(RateLimitStoreError::Unavailable(
            "rate limit mutation lock timed out".to_string(),
        ))
    }

    async fn release_mutation_lock(&self, lease: Option<ou_cache::LockLease>) {
        if let (Some(ref lock), Some(lease)) = (&self.lock, lease) {
            let _ = lock.release(&lease).await;
        }
    }

    async fn read_distinct_set(
        &self,
        key: &str,
        now_ms: u64,
    ) -> Result<Option<StoredDistinctSet>, RateLimitStoreError> {
        let Some(raw) = self.cache.get(key).await? else {
            return Ok(None);
        };
        let parsed: StoredDistinctSet = serde_json::from_str(&raw)
            .map_err(|e| RateLimitStoreError::Unavailable(e.to_string()))?;
        if parsed.expires_at_ms <= now_ms {
            return Ok(None);
        }
        Ok(Some(parsed))
    }

    async fn add_distinct_value(
        &self,
        key: &str,
        value: &str,
        now_ms: u64,
        ttl_ms: u64,
    ) -> Result<u64, RateLimitStoreError> {
        let mut stored = self
            .read_distinct_set(key, now_ms)
            .await?
            .unwrap_or(StoredDistinctSet {
                values: Vec::new(),
                expires_at_ms: now_ms.saturating_add(ttl_ms),
            });
        if !stored.values.iter().any(|existing| existing == value) {
            stored.values.push(value.to_string());
        }
        let remaining_ms = stored.expires_at_ms.saturating_sub(now_ms).max(1);
        self.cache
            .set(key, stored.encode(), Duration::from_millis(remaining_ms))
            .await?;
        Ok(u64::try_from(stored.values.len()).unwrap_or(u64::MAX))
    }
}

#[async_trait]
impl RateLimitStore for CacheRateLimitStore {
    fn now_ms(&self) -> u64 {
        self.clock.now_ms()
    }

    async fn get_count(&self, key: &str) -> Result<u64, RateLimitStoreError> {
        if let Some(valkey) = &self.valkey {
            return valkey_counters::get_count(valkey, key).await;
        }
        let now = self.clock.now_ms();
        let Some(raw) = self.cache.get(key).await? else {
            return Ok(0);
        };
        let parsed: StoredCounter = serde_json::from_str(&raw)
            .map_err(|e| RateLimitStoreError::Unavailable(e.to_string()))?;
        if parsed.expires_at_ms <= now {
            return Ok(0);
        }
        Ok(parsed.count)
    }

    async fn increment_by(
        &self,
        key: &str,
        delta: u64,
        ttl_seconds: u64,
    ) -> Result<u64, RateLimitStoreError> {
        if let Some(valkey) = &self.valkey {
            return valkey_counters::increment_by(valkey, key, delta, ttl_seconds).await;
        }
        let _local = self.local_gate.lock().await;
        let lease = self.acquire_mutation_lock(key).await?;
        let now = self.clock.now_ms();
        let ttl_ms = ttl_seconds.saturating_mul(1000).max(1);

        let result = async {
            let existing = match self.cache.get(key).await? {
                Some(raw) => serde_json::from_str::<StoredCounter>(&raw)
                    .map_err(|e| RateLimitStoreError::Unavailable(e.to_string()))?
                    .into(),
                None => None,
            };

            let (new_count, expires_at_ms) = match existing {
                Some(StoredCounter {
                    count,
                    expires_at_ms,
                }) if expires_at_ms > now => (count.saturating_add(delta), expires_at_ms),
                _ => (delta, now.saturating_add(ttl_ms)),
            };

            let remaining_ms = expires_at_ms.saturating_sub(now).max(1);
            let encoded = StoredCounter {
                count: new_count,
                expires_at_ms,
            }
            .encode();
            self.cache
                .set(key, encoded, Duration::from_millis(remaining_ms))
                .await?;
            Ok(new_count)
        }
        .await;

        self.release_mutation_lock(lease).await;
        result
    }

    async fn decrement_by(
        &self,
        key: &str,
        delta: u64,
        ttl_seconds: u64,
    ) -> Result<u64, RateLimitStoreError> {
        if let Some(valkey) = &self.valkey {
            return valkey_counters::decrement_by(valkey, key, delta, ttl_seconds).await;
        }
        let _local = self.local_gate.lock().await;
        let lease = self.acquire_mutation_lock(key).await?;
        let now = self.clock.now_ms();
        let ttl_ms = ttl_seconds.saturating_mul(1000).max(1);

        let result = async {
            let existing = match self.cache.get(key).await? {
                Some(raw) => Some(
                    serde_json::from_str::<StoredCounter>(&raw)
                        .map_err(|e| RateLimitStoreError::Unavailable(e.to_string()))?,
                ),
                None => None,
            };
            let (new_count, expires_at_ms) = match existing {
                Some(StoredCounter {
                    count,
                    expires_at_ms,
                }) if expires_at_ms > now => (count.saturating_sub(delta), expires_at_ms),
                _ => (0, now.saturating_add(ttl_ms)),
            };
            let remaining_ms = expires_at_ms.saturating_sub(now).max(1);
            let encoded = StoredCounter {
                count: new_count,
                expires_at_ms,
            }
            .encode();
            self.cache
                .set(key, encoded, Duration::from_millis(remaining_ms))
                .await?;
            Ok(new_count)
        }
        .await;

        self.release_mutation_lock(lease).await;
        result
    }

    async fn check_and_add_distinct(
        &self,
        address_key: &str,
        network_key: Option<&str>,
        value: Option<&str>,
        address_limit: u64,
        network_limit: u64,
        ttl_seconds: u64,
    ) -> Result<DistinctRefusal, RateLimitStoreError> {
        if let Some(valkey) = &self.valkey {
            return valkey_counters::check_and_add_distinct(
                valkey,
                address_key,
                network_key,
                value,
                address_limit,
                network_limit,
                ttl_seconds,
            )
            .await;
        }
        let _local = self.local_gate.lock().await;
        let lock_target = network_key.unwrap_or(address_key);
        let lease = self.acquire_mutation_lock(lock_target).await?;
        let now = self.clock.now_ms();
        let ttl_ms = ttl_seconds.saturating_mul(1000).max(1);

        let result = async {
            if let Some(net_key) = network_key {
                if let Some(net_set) = self.read_distinct_set(net_key, now).await? {
                    if u64::try_from(net_set.values.len()).unwrap_or(u64::MAX) > network_limit {
                        return Ok(DistinctRefusal::Ipv6Network {
                            first_in_window: false,
                        });
                    }
                }
            }

            if let Some(addr_set) = self.read_distinct_set(address_key, now).await? {
                if u64::try_from(addr_set.values.len()).unwrap_or(u64::MAX) > address_limit {
                    return Ok(DistinctRefusal::Address {
                        first_in_window: false,
                    });
                }
            }

            let Some(val) = value else {
                return Ok(DistinctRefusal::Allowed);
            };
            if val.is_empty() {
                return Err(RateLimitStoreError::Unavailable(
                    "An empty value cannot be counted as a different one".to_string(),
                ));
            }

            let new_addr_len = self
                .add_distinct_value(address_key, val, now, ttl_ms)
                .await?;
            if new_addr_len > address_limit {
                return Ok(DistinctRefusal::Address {
                    first_in_window: true,
                });
            }

            if let Some(net_key) = network_key {
                let new_net_len = self.add_distinct_value(net_key, val, now, ttl_ms).await?;
                if new_net_len > network_limit {
                    return Ok(DistinctRefusal::Ipv6Network {
                        first_in_window: true,
                    });
                }
            }

            Ok(DistinctRefusal::Allowed)
        }
        .await;

        self.release_mutation_lock(lease).await;
        result
    }

    async fn claim_once(
        &self,
        key: &str,
        value: &str,
        ttl_seconds: u64,
    ) -> Result<bool, RateLimitStoreError> {
        if let Some(valkey) = &self.valkey {
            return valkey_counters::claim_once(valkey, key, value, ttl_seconds).await;
        }
        let ttl = Duration::from_secs(ttl_seconds.max(1));
        if let Some(ref lock) = self.lock {
            let acquired = lock.acquire(key, ttl).await?;
            return Ok(acquired.is_some());
        }
        let _local = self.local_gate.lock().await;
        if self.cache.get(key).await?.is_some() {
            return Ok(false);
        }
        self.cache.set(key, value.to_string(), ttl).await?;
        Ok(true)
    }
}

// ============================================================================
// Dual-Tier Client Counter (`ClientRateLimitCounter.ts` parity)
// ============================================================================

/// Specification for a client-keyed counter (counted per address, and for IPv6 per `/64`).
#[derive(Debug, Clone)]
pub struct ClientCounterSpec<S> {
    /// Scope reported when this counter refuses a request.
    pub scope: S,
    /// Per-address limit within the fixed window.
    pub limit: u64,
    /// Optional explicit IPv6 `/64` limit; defaults to `10 * limit`.
    pub ipv6_network_limit: Option<u64>,
    /// Key prefix before client segment (rendered as `{key_prefix}{client}:{window_index}`).
    pub key_prefix: String,
    /// Window index suffix.
    pub window_index: u64,
}

impl<S> ClientCounterSpec<S> {
    fn key_for(&self, client_segment: &str) -> String {
        format!(
            "{}{}:{}",
            self.key_prefix, client_segment, self.window_index
        )
    }

    fn effective_network_limit(&self) -> u64 {
        self.ipv6_network_limit
            .unwrap_or(get_ipv6_network_rate_limit(self.limit))
    }
}

/// Specification for a fixed (non-IP-keyed) counter counted alongside client counters.
#[derive(Debug, Clone)]
pub struct FixedCounterSpec<S> {
    /// Scope reported when this counter refuses a request.
    pub scope: S,
    /// Complete Redis/store key (including window index).
    pub key: String,
    /// Maximum count allowed within the window.
    pub limit: u64,
}

/// The name a rate limit's scope is counted under (`rate_limit.scope`), as Node's limiters named
/// it (their scope enums' values).
pub trait RateLimitScopeName {
    /// The scope's name.
    fn scope_name(&self) -> &'static str;
}

impl RateLimitScopeName for &'static str {
    fn scope_name(&self) -> &'static str {
        self
    }
}

/// Implements [`RateLimitScopeName`] for a scope enum, each variant with Node's name.
#[macro_export]
macro_rules! rate_limit_scope_names {
    ($scope:ty { $($variant:ident => $name:literal),+ $(,)? }) => {
        impl $crate::rate_limit::RateLimitScopeName for $scope {
            fn scope_name(&self) -> &'static str {
                match self {
                    $(Self::$variant => $name,)+
                }
            }
        }
    };
}

/// Refusal metadata returned when any counter crosses its limit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CounterRefusal<S> {
    /// Scope of the first counter that exceeded its limit.
    pub scope: S,
    /// Populated when the client's IPv6 `/64` aggregate limit refused the request.
    pub ipv6_network_64: Option<String>,
    /// `true` only on the request that first crossed the threshold in this window.
    pub is_first_refusal_in_window: bool,
}

/// Unified outcome returned by every OneUptime rate limiter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RateLimitDecision<S> {
    /// Request is within all configured rate limits.
    Allowed,
    /// Request exceeded a rate limit (`429 Too Many Requests` + `Retry-After`).
    RateLimited {
        /// Which counter scope rejected the request.
        scope: S,
        /// Seconds remaining until the current fixed window ends (`>= 1`).
        retry_after_seconds: u64,
        /// Set when rejected by the client's IPv6 `/64` aggregate limit.
        ipv6_network_64: Option<String>,
        /// `true` only for the first over-limit request in the window.
        is_first_rejection_in_window: bool,
    },
    /// Backing store was unreachable or failed (`503` if fail-closed, allowed if fail-open).
    CounterUnavailable,
}

/// Computes the fixed-window index `floor(now_ms / (window_seconds * 1000))`.
pub fn window_index_for(now_ms: u64, window_seconds: u64) -> u64 {
    let window_ms = window_seconds.max(1).saturating_mul(1000);
    now_ms / window_ms
}

/// Computes seconds remaining until the end of the current fixed window, always `>= 1`.
pub fn seconds_until_window_end(now_ms: u64, window_seconds: u64) -> u64 {
    let window_ms = window_seconds.max(1).saturating_mul(1000);
    let ms_into_window = now_ms % window_ms;
    let remaining_ms = window_ms - ms_into_window;
    remaining_ms.div_ceil(1000).max(1)
}

/// Sanitizes a caller-influenced Redis key segment as each Node limiter's
/// `sanitizeKeySegment` does: the first 64 UTF-16 code units, each one outside
/// `[a-zA-Z0-9._:%\-[\]]` (and `@` where allowed) written as `_`. A character past
/// the Basic Multilingual Plane is two code units in JavaScript, so it is two `_`.
pub fn sanitize_key_segment(value: &str, allow_at_sign: bool) -> String {
    value
        .encode_utf16()
        .take(MAX_KEY_SEGMENT_LENGTH)
        .map(|unit| match u8::try_from(unit).map(char::from) {
            Ok(c)
                if c.is_ascii_alphanumeric()
                    || matches!(c, '.' | '_' | ':' | '%' | '-' | '[' | ']')
                    || (allow_at_sign && c == '@') =>
            {
                c
            }
            _ => '_',
        })
        .collect()
}

/// Dual-tier fixed-window counter engine matching `ClientRateLimitCounter.ts`.
///
/// Order of operations:
/// 1. For IPv6 clients, read `/64` counters first. If any `/64` is already over its
///    limit (`10 * per_address_limit`), refuse immediately **without** incrementing
///    individual address counters.
/// 2. Increment fixed counters and per-address counters. If any exceeds its limit,
///    refuse **without** incrementing `/64` counters (so one noisy host never burns
///    the shared `/64` allowance).
/// 3. Increment `/64` counters. If any exceeds its limit, refuse.
///
/// Each refusal is counted in `oneuptime.rate_limit.rejected.count` by its scope and the count
/// that refused it, and a store that did not answer in `oneuptime.rate_limit.unavailable.count`
/// (`ClientRateLimitCounter.recordRefusal` and `recordUnavailable`).
pub async fn count_client_request<S: Copy + RateLimitScopeName>(
    store: &dyn RateLimitStore,
    client_ip: &str,
    ttl_seconds: u64,
    fixed_counters: &[FixedCounterSpec<S>],
    client_counters: &[ClientCounterSpec<S>],
) -> Result<Option<CounterRefusal<S>>, RateLimitStoreError> {
    let counted = count_uncounted_client_request(
        store,
        client_ip,
        ttl_seconds,
        fixed_counters,
        client_counters,
    )
    .await;
    match &counted {
        Ok(Some((refusal, granularity))) => {
            count_rate_limit_refusal(refusal.scope.scope_name(), *granularity);
        }
        Ok(None) => {}
        Err(_) => count_rate_limit_unavailable(),
    }
    counted.map(|refused| refused.map(|(refusal, _)| refusal))
}

/// [`count_client_request`], with the count that refused: the client's address, its IPv6 `/64`,
/// or a fixed count.
async fn count_uncounted_client_request<S: Copy>(
    store: &dyn RateLimitStore,
    client_ip: &str,
    ttl_seconds: u64,
    fixed_counters: &[FixedCounterSpec<S>],
    client_counters: &[ClientCounterSpec<S>],
) -> Result<Option<(CounterRefusal<S>, RateLimitGranularity)>, RateLimitStoreError> {
    let client = RateLimitClient::from_client_ip(client_ip);
    let network = client.ipv6_network_64.as_deref();

    // Step 1: Pre-check IPv6 /64 counters before incrementing address counters.
    if let Some(net) = network {
        for spec in client_counters {
            let net_key = spec.key_for(net);
            let current = store.get_count(&net_key).await?;
            if current > spec.effective_network_limit() {
                return Ok(Some((
                    CounterRefusal {
                        scope: spec.scope,
                        ipv6_network_64: Some(net.to_string()),
                        is_first_refusal_in_window: false,
                    },
                    RateLimitGranularity::Ipv6Network,
                )));
            }
        }
    }

    // Step 2: Increment fixed counters, then per-address counters.
    let mut first_refusal: Option<(CounterRefusal<S>, RateLimitGranularity)> = None;
    for spec in fixed_counters {
        let count = store.increment_by(&spec.key, 1, ttl_seconds).await?;
        if first_refusal.is_none() && count > spec.limit {
            first_refusal = Some((
                CounterRefusal {
                    scope: spec.scope,
                    ipv6_network_64: None,
                    is_first_refusal_in_window: count == spec.limit + 1,
                },
                RateLimitGranularity::Fixed,
            ));
        }
    }
    for spec in client_counters {
        let addr_key = spec.key_for(&client.address);
        let count = store.increment_by(&addr_key, 1, ttl_seconds).await?;
        if first_refusal.is_none() && count > spec.limit {
            first_refusal = Some((
                CounterRefusal {
                    scope: spec.scope,
                    ipv6_network_64: None,
                    is_first_refusal_in_window: count == spec.limit + 1,
                },
                RateLimitGranularity::Address,
            ));
        }
    }

    // Over-limit address does NOT increment /64.
    if first_refusal.is_some() {
        return Ok(first_refusal);
    }

    // Step 3: Increment IPv6 /64 counters.
    if let Some(net) = network {
        let mut net_refusal: Option<(CounterRefusal<S>, RateLimitGranularity)> = None;
        for spec in client_counters {
            let net_key = spec.key_for(net);
            let net_limit = spec.effective_network_limit();
            let count = store.increment_by(&net_key, 1, ttl_seconds).await?;
            if net_refusal.is_none() && count > net_limit {
                net_refusal = Some((
                    CounterRefusal {
                        scope: spec.scope,
                        ipv6_network_64: Some(net.to_string()),
                        is_first_refusal_in_window: count == net_limit + 1,
                    },
                    RateLimitGranularity::Ipv6Network,
                ));
            }
        }
        return Ok(net_refusal);
    }

    Ok(None)
}

/// The token of an `Authorization` value `/^Bearer\s+(.+)$/i` matches, trimmed, as
/// `McpOAuthRateLimit.resolveCredentialKey` reads it; `None` for any other value.
fn bearer_token(authorization: &str) -> Option<&str> {
    let scheme = authorization.get(..6)?;
    let rest = authorization.get(6..)?;
    let token = rest.trim();
    (scheme.eq_ignore_ascii_case("bearer")
        && rest.starts_with(char::is_whitespace)
        && !token.is_empty())
    .then_some(token)
}

/// Builds a standardized HTTP 429 (`Retry-After`) or 503 JSON error response, in the
/// envelope `Response.sendErrorResponse` answers a rate limiter's refusal with:
/// `{ "message": ... }`.
pub fn build_rate_limit_response(
    status: StatusCode,
    message: &str,
    retry_after_seconds: Option<u64>,
) -> Response<Body> {
    let mut resp = (status, Json(serde_json::json!({ "message": message }))).into_response();
    if let Some(secs) = retry_after_seconds {
        resp.headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from(secs.max(1)));
    }
    resp
}

/// A limiter's setting, read as Node's limiters read theirs, with `parseIntEnvVar`.
fn parse_pos_u64(env: &EnvSource, key: &str, default: u64) -> u64 {
    parse_int(env, key, default)
}

fn parse_pos_u64_fallback(env: &EnvSource, primary: &str, fallback_key: &str, default: u64) -> u64 {
    let fallback_val = parse_pos_u64(env, fallback_key, default);
    parse_pos_u64(env, primary, fallback_val)
}

// ============================================================================
// 1. IdentityRateLimit (`identity:rl:`, 15m, ALL 14 buckets, ALL fail-closed 503)
// ============================================================================

/// Buckets supported by `IdentityRateLimit` (all fail-closed `503`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IdentityRateLimitBucket {
    /// `POST /login` (10 acct+IP / 150 IP).
    Login,
    /// `POST /status-page/login` (10 acct+IP / 150 IP).
    StatusPageLogin,
    /// `POST /public-dashboard-api/private-user/login/:dashboardId` (10 acct+IP / 150 IP).
    DashboardPrivateUserLogin,
    /// `POST /api/form/private-user/login/:formId` (10 acct+IP / 150 IP).
    FormPrivateUserLogin,
    /// `POST /verify-totp-auth`, `/verify-webauthn-auth`, `/verify-totp-enrolment` (10 acct+IP / 150 IP).
    TwoFactor,
    /// `POST /verify-backup-code` (10 acct+IP / 150 IP).
    BackupCode,
    /// `POST /signup` (10 acct+IP / 150 IP).
    SignUp,
    /// `POST /api/user/reauthentication` (10 acct+IP / 150 IP).
    Reauthentication,
    /// Discoverable passkey routes (300 IP).
    Passkey,
    /// `POST /identity/mobile-sso-exchange` (300 IP).
    MobileSsoExchange,
    /// `POST /identity/refresh-token` (300 IP).
    RefreshToken,
    /// `POST /login-with-magic-link` (150 IP).
    MagicLink,
    /// `POST /sign-up-invitation` (150 IP).
    SignUpInvitation,
    /// `POST /resend-verification-email` (20 IP).
    VerificationEmailResend,
}

impl IdentityRateLimitBucket {
    /// Exact wire/Redis bucket name matching `IdentityRateLimit.ts`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Login => "login",
            Self::StatusPageLogin => "status-page-login",
            Self::DashboardPrivateUserLogin => "dashboard-private-user-login",
            Self::FormPrivateUserLogin => "form-private-user-login",
            Self::TwoFactor => "two-factor",
            Self::BackupCode => "backup-code",
            Self::SignUp => "sign-up",
            Self::Reauthentication => "reauthentication",
            Self::Passkey => "passkey",
            Self::MobileSsoExchange => "mobile-sso-exchange",
            Self::RefreshToken => "refresh-token",
            Self::MagicLink => "magic-link",
            Self::SignUpInvitation => "sign-up-invitation",
            Self::VerificationEmailResend => "verification-email-resend",
        }
    }

    /// Returns `(rate_limited_429_message, unavailable_503_message)`.
    pub fn refusal_messages(self) -> (&'static str, &'static str) {
        match self {
            Self::VerificationEmailResend => (
                "Too many requests for a new verification email. Please try again later.",
                "Unable to send a verification email right now. Please try again shortly.",
            ),
            Self::SignUp => (
                "Too many sign-up attempts. Please try again later.",
                "Unable to sign you up right now. Please try again shortly.",
            ),
            // `REAUTHENTICATION_MESSAGES` (`Types/Accounts/Reauthentication.ts`), whose
            // text is also the key the UI translates by.
            Self::Reauthentication => (
                "Too many attempts to confirm it's you. Try again in a few minutes.",
                "We could not confirm it's you right now. Try again in a minute.",
            ),
            Self::RefreshToken => (
                "Too many session refresh requests. Please try again later.",
                "Unable to refresh your session right now. Please try again shortly.",
            ),
            _ => (
                "Too many sign-in attempts. Please try again later.",
                "Unable to sign you in right now. Please try again shortly.",
            ),
        }
    }
}

/// Counter scope for `IdentityRateLimit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityRateLimitScope {
    /// Per account + client IP.
    Account,
    /// Per client IP across all accounts.
    Ip,
}

rate_limit_scope_names!(IdentityRateLimitScope { Account => "account", Ip => "ip" });

/// Per-bucket window and threshold configuration for `IdentityRateLimit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdentityBucketConfig {
    /// Fixed window duration in seconds (default `900`).
    pub window_seconds: u64,
    /// Maximum attempts per `(account, IP)` per window.
    pub per_account_limit: u64,
    /// Maximum attempts per IP per window.
    pub per_ip_limit: u64,
}

/// Configuration for all 14 `IdentityRateLimit` buckets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityRateLimitConfig {
    /// Bucket limits map.
    pub buckets: HashMap<IdentityRateLimitBucket, IdentityBucketConfig>,
}

impl Default for IdentityRateLimitConfig {
    fn default() -> Self {
        Self::from_env(&EnvSource::new())
    }
}

impl IdentityRateLimitConfig {
    /// Parses all 14 identity bucket settings from `env` with exact OneUptime defaults.
    pub fn from_env(env: &EnvSource) -> Self {
        let mut buckets = HashMap::new();
        let w = 15 * 60;

        let dual_specs = [
            (
                IdentityRateLimitBucket::Login,
                "IDENTITY_LOGIN_RATE_LIMIT",
                10,
                150,
            ),
            (
                IdentityRateLimitBucket::StatusPageLogin,
                "IDENTITY_STATUS_PAGE_LOGIN_RATE_LIMIT",
                10,
                150,
            ),
            (
                IdentityRateLimitBucket::DashboardPrivateUserLogin,
                "IDENTITY_DASHBOARD_PRIVATE_USER_LOGIN_RATE_LIMIT",
                10,
                150,
            ),
            (
                IdentityRateLimitBucket::FormPrivateUserLogin,
                "IDENTITY_FORM_PRIVATE_USER_LOGIN_RATE_LIMIT",
                10,
                150,
            ),
            (
                IdentityRateLimitBucket::TwoFactor,
                "IDENTITY_TWO_FACTOR_RATE_LIMIT",
                10,
                150,
            ),
            (
                IdentityRateLimitBucket::BackupCode,
                "IDENTITY_BACKUP_CODE_RATE_LIMIT",
                10,
                150,
            ),
            (
                IdentityRateLimitBucket::SignUp,
                "IDENTITY_SIGN_UP_RATE_LIMIT",
                10,
                150,
            ),
            (
                IdentityRateLimitBucket::Reauthentication,
                "IDENTITY_REAUTHENTICATION_RATE_LIMIT",
                10,
                150,
            ),
        ];

        for (bucket, prefix, def_acct, def_ip) in dual_specs {
            buckets.insert(
                bucket,
                IdentityBucketConfig {
                    window_seconds: parse_pos_u64(env, &format!("{prefix}_WINDOW_SECONDS"), w),
                    per_account_limit: parse_pos_u64(
                        env,
                        &format!("{prefix}_PER_ACCOUNT_PER_WINDOW"),
                        def_acct,
                    ),
                    per_ip_limit: parse_pos_u64(
                        env,
                        &format!("{prefix}_PER_IP_PER_WINDOW"),
                        def_ip,
                    ),
                },
            );
        }

        let ip_only_specs = [
            (
                IdentityRateLimitBucket::Passkey,
                "IDENTITY_PASSKEY_RATE_LIMIT",
                300,
            ),
            (
                IdentityRateLimitBucket::MobileSsoExchange,
                "IDENTITY_MOBILE_SSO_EXCHANGE_RATE_LIMIT",
                300,
            ),
            (
                IdentityRateLimitBucket::RefreshToken,
                "IDENTITY_REFRESH_TOKEN_RATE_LIMIT",
                300,
            ),
            (
                IdentityRateLimitBucket::MagicLink,
                "IDENTITY_MAGIC_LINK_RATE_LIMIT",
                150,
            ),
            (
                IdentityRateLimitBucket::SignUpInvitation,
                "IDENTITY_SIGN_UP_INVITATION_RATE_LIMIT",
                150,
            ),
            (
                IdentityRateLimitBucket::VerificationEmailResend,
                "IDENTITY_VERIFICATION_EMAIL_RESEND_RATE_LIMIT",
                20,
            ),
        ];

        for (bucket, prefix, def_ip) in ip_only_specs {
            let ip_lim = parse_pos_u64(env, &format!("{prefix}_PER_IP_PER_WINDOW"), def_ip);
            buckets.insert(
                bucket,
                IdentityBucketConfig {
                    window_seconds: parse_pos_u64(env, &format!("{prefix}_WINDOW_SECONDS"), w),
                    per_account_limit: ip_lim,
                    per_ip_limit: ip_lim,
                },
            );
        }

        Self { buckets }
    }

    /// Returns the active configuration for `bucket`.
    pub fn bucket(&self, bucket: IdentityRateLimitBucket) -> IdentityBucketConfig {
        self.buckets
            .get(&bucket)
            .copied()
            .unwrap_or(IdentityBucketConfig {
                window_seconds: 900,
                per_account_limit: 10,
                per_ip_limit: 150,
            })
    }
}

/// Fail-closed rate limiter for all 14 identity & authentication endpoints (`identity:rl:`).
#[derive(Debug, Clone)]
pub struct IdentityRateLimit {
    /// Redis/store key prefix (`"identity:rl:"`).
    pub key_prefix: &'static str,
    store: Arc<dyn RateLimitStore>,
    config: IdentityRateLimitConfig,
}

impl IdentityRateLimit {
    /// Exact key prefix matching `IdentityRateLimit.ts`.
    pub const KEY_PREFIX: &'static str = "identity:rl:";

    /// Creates a new `IdentityRateLimit`.
    pub fn new(store: Arc<dyn RateLimitStore>, config: IdentityRateLimitConfig) -> Self {
        Self {
            key_prefix: Self::KEY_PREFIX,
            store,
            config,
        }
    }

    /// Returns the bucket configuration for `bucket`.
    pub fn bucket_config(&self, bucket: IdentityRateLimitBucket) -> IdentityBucketConfig {
        self.config.bucket(bucket)
    }

    /// Extracts and normalizes an account email key from JSON request bodies (supporting
    /// both `data.email` and top-level `email`, as bare strings or `{ _type: "Email", value }`).
    pub fn resolve_account_key(body: &serde_json::Value) -> String {
        // `data?.["email"] ?? body?.["email"]`: a null address falls through too.
        let field = body
            .get("data")
            .and_then(|d| d.as_object())
            .and_then(|d| d.get("email"))
            .filter(|email| !email.is_null())
            .or_else(|| body.get("email"));

        let raw = match field {
            Some(serde_json::Value::String(s)) => Some(s.as_str()),
            Some(serde_json::Value::Object(obj)) => obj.get("value").and_then(|v| v.as_str()),
            _ => None,
        };

        match raw.map(js_trim).filter(|s| !s.is_empty()) {
            Some(email) => sanitize_key_segment(&email.to_lowercase(), true),
            None => "none".to_string(),
        }
    }

    /// Consumes one request attempt in `bucket` for `(account_key, client_ip)`.
    pub async fn consume(
        &self,
        bucket: IdentityRateLimitBucket,
        account_key: &str,
        client_ip: &str,
    ) -> RateLimitDecision<IdentityRateLimitScope> {
        let cfg = self.config.bucket(bucket);
        let now_ms = self.store.now_ms();
        let window_idx = window_index_for(now_ms, cfg.window_seconds);
        let ttl = cfg.window_seconds.saturating_mul(RATE_LIMIT_TTL_MULTIPLIER);
        let b = bucket.as_str();
        let acct = sanitize_key_segment(account_key, true);

        let counters = [
            ClientCounterSpec {
                scope: IdentityRateLimitScope::Account,
                limit: cfg.per_account_limit,
                ipv6_network_limit: None,
                key_prefix: format!("{}{b}:a:{acct}:", self.key_prefix),
                window_index: window_idx,
            },
            ClientCounterSpec {
                scope: IdentityRateLimitScope::Ip,
                limit: cfg.per_ip_limit,
                ipv6_network_limit: None,
                key_prefix: format!("{}{b}:i:", self.key_prefix),
                window_index: window_idx,
            },
        ];

        match count_client_request(self.store.as_ref(), client_ip, ttl, &[], &counters).await {
            Ok(None) => RateLimitDecision::Allowed,
            Ok(Some(refusal)) => RateLimitDecision::RateLimited {
                scope: refusal.scope,
                retry_after_seconds: seconds_until_window_end(now_ms, cfg.window_seconds),
                ipv6_network_64: refusal.ipv6_network_64,
                is_first_rejection_in_window: refusal.is_first_refusal_in_window,
            },
            Err(_) => RateLimitDecision::CounterUnavailable,
        }
    }

    /// Evaluates a request and returns `None` when allowed or `Some(Response)` (`429`/`503`).
    /// Identity routes always fail closed (`503`) on store outage.
    pub async fn enforce(
        &self,
        bucket: IdentityRateLimitBucket,
        account_key: &str,
        client_ip: &str,
    ) -> Option<Response<Body>> {
        let (msg_429, msg_503) = bucket.refusal_messages();
        match self.consume(bucket, account_key, client_ip).await {
            RateLimitDecision::Allowed => None,
            RateLimitDecision::RateLimited {
                retry_after_seconds,
                ..
            } => Some(build_rate_limit_response(
                StatusCode::TOO_MANY_REQUESTS,
                msg_429,
                Some(retry_after_seconds),
            )),
            RateLimitDecision::CounterUnavailable => Some(build_rate_limit_response(
                StatusCode::SERVICE_UNAVAILABLE,
                msg_503,
                None,
            )),
        }
    }
}

// ============================================================================
// 2. FormRateLimit (`form:rl:`)
// ============================================================================

/// Buckets for `FormRateLimit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormRateLimitBucket {
    /// `GET /api/form/public/:shareKey` (60s, 120 form+IP / 600 IP, fail-open).
    Read,
    /// `POST /api/form/public/:shareKey/submit` (15m, 10 form+IP / 30 IP, fail-closed `503`).
    Submit,
}

impl FormRateLimitBucket {
    /// Wire/Redis bucket name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Submit => "submit",
        }
    }
}

/// Scopes for `FormRateLimit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormRateLimitScope {
    /// Per form + client IP.
    FormAndIp,
    /// Per client IP across all forms.
    Ip,
    /// Per form across all clients (post-validation submissions / hourly file allowance).
    Form,
}

rate_limit_scope_names!(FormRateLimitScope { FormAndIp => "form-and-ip", Ip => "ip", Form => "form" });

/// Configuration for `FormRateLimit` (with `FORM_*` -> `INCIDENT_FORM_*` env fallback).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormRateLimitConfig {
    /// Read window seconds (default `60`).
    pub read_window_seconds: u64,
    /// Read per form + IP limit (default `120`).
    pub read_per_form_and_ip: u64,
    /// Read per IP limit (default `600`).
    pub read_per_ip: u64,
    /// Submit window seconds (default `900`).
    pub submit_window_seconds: u64,
    /// Submit per form + IP limit (default `10`).
    pub submit_per_form_and_ip: u64,
    /// Submit per IP limit (default `30`).
    pub submit_per_ip: u64,
    /// Post-validation per-form submission window seconds (default `3600`).
    pub submit_per_form_window_seconds: u64,
    /// Post-validation per-form submission ceiling (default `60`).
    pub submit_per_form_limit: u64,
    /// File byte allowance window seconds (default `3600`).
    pub file_window_seconds: u64,
    /// File byte allowance ceiling per form per window (default `200 MiB`).
    pub file_limit_bytes: u64,
}

impl Default for FormRateLimitConfig {
    fn default() -> Self {
        Self::from_env(&EnvSource::new())
    }
}

impl FormRateLimitConfig {
    /// Loads form rate limit settings from `FORM_*` with `INCIDENT_FORM_*` fallback.
    pub fn from_env(env: &EnvSource) -> Self {
        let mb = parse_pos_u64_fallback(
            env,
            "FORM_SUBMIT_FILE_RATE_LIMIT_MEGABYTES_PER_FORM_PER_WINDOW",
            "INCIDENT_FORM_SUBMIT_FILE_RATE_LIMIT_MEGABYTES_PER_FORM_PER_WINDOW",
            200,
        );
        Self {
            read_window_seconds: parse_pos_u64_fallback(
                env,
                "FORM_RATE_LIMIT_WINDOW_SECONDS",
                "INCIDENT_FORM_RATE_LIMIT_WINDOW_SECONDS",
                60,
            ),
            read_per_form_and_ip: parse_pos_u64_fallback(
                env,
                "FORM_RATE_LIMIT_PER_FORM_AND_IP_PER_WINDOW",
                "INCIDENT_FORM_RATE_LIMIT_PER_FORM_AND_IP_PER_WINDOW",
                120,
            ),
            read_per_ip: parse_pos_u64_fallback(
                env,
                "FORM_RATE_LIMIT_PER_IP_PER_WINDOW",
                "INCIDENT_FORM_RATE_LIMIT_PER_IP_PER_WINDOW",
                600,
            ),
            submit_window_seconds: parse_pos_u64_fallback(
                env,
                "FORM_SUBMIT_RATE_LIMIT_WINDOW_SECONDS",
                "INCIDENT_FORM_SUBMIT_RATE_LIMIT_WINDOW_SECONDS",
                15 * 60,
            ),
            submit_per_form_and_ip: parse_pos_u64_fallback(
                env,
                "FORM_SUBMIT_RATE_LIMIT_PER_FORM_AND_IP_PER_WINDOW",
                "INCIDENT_FORM_SUBMIT_RATE_LIMIT_PER_FORM_AND_IP_PER_WINDOW",
                10,
            ),
            submit_per_ip: parse_pos_u64_fallback(
                env,
                "FORM_SUBMIT_RATE_LIMIT_PER_IP_PER_WINDOW",
                "INCIDENT_FORM_SUBMIT_RATE_LIMIT_PER_IP_PER_WINDOW",
                30,
            ),
            submit_per_form_window_seconds: parse_pos_u64_fallback(
                env,
                "FORM_SUBMIT_RATE_LIMIT_PER_FORM_WINDOW_SECONDS",
                "INCIDENT_FORM_SUBMIT_RATE_LIMIT_PER_FORM_WINDOW_SECONDS",
                60 * 60,
            ),
            submit_per_form_limit: parse_pos_u64_fallback(
                env,
                "FORM_SUBMIT_RATE_LIMIT_PER_FORM_PER_WINDOW",
                "INCIDENT_FORM_SUBMIT_RATE_LIMIT_PER_FORM_PER_WINDOW",
                60,
            ),
            file_window_seconds: parse_pos_u64_fallback(
                env,
                "FORM_SUBMIT_FILE_RATE_LIMIT_WINDOW_SECONDS",
                "INCIDENT_FORM_SUBMIT_FILE_RATE_LIMIT_WINDOW_SECONDS",
                60 * 60,
            ),
            file_limit_bytes: mb.saturating_mul(1024 * 1024),
        }
    }
}

/// Public form read/submit/post-validation/file-allowance rate limiter (`form:rl:`).
#[derive(Debug, Clone)]
pub struct FormRateLimit {
    /// Redis/store key prefix (`"form:rl:"`).
    pub key_prefix: &'static str,
    store: Arc<dyn RateLimitStore>,
    config: FormRateLimitConfig,
}

impl FormRateLimit {
    /// Exact key prefix matching `FormRateLimit.ts`.
    pub const KEY_PREFIX: &'static str = "form:rl:";

    /// Creates a new `FormRateLimit`.
    pub fn new(store: Arc<dyn RateLimitStore>, config: FormRateLimitConfig) -> Self {
        Self {
            key_prefix: Self::KEY_PREFIX,
            store,
            config,
        }
    }

    /// Returns the active configuration.
    pub fn config(&self) -> FormRateLimitConfig {
        self.config
    }

    /// Normalizes a form share key or form ID into `k:<uuid>`, `"none"`, or `"invalid"`.
    pub fn resolve_form_key(raw: Option<&str>) -> String {
        let Some(trimmed) = raw.map(js_trim).filter(|s| !s.is_empty()) else {
            return "none".to_string();
        };
        if is_hyphenated_uuid(trimmed) {
            format!("k:{}", trimmed.to_ascii_lowercase())
        } else {
            "invalid".to_string()
        }
    }

    /// Normalizes a custom-domain host into `d:<host>` or `"invalid"`.
    pub fn resolve_custom_domain_key(hostname: Option<&str>) -> String {
        let Some(trimmed) = hostname.map(js_trim).filter(|s| !s.is_empty()) else {
            return "invalid".to_string();
        };
        format!("d:{}", sanitize_key_segment(&trimmed.to_lowercase(), false))
    }

    /// Consumes one request against per-form+IP and per-IP counters.
    pub async fn consume(
        &self,
        bucket: FormRateLimitBucket,
        form_key: &str,
        client_ip: &str,
    ) -> RateLimitDecision<FormRateLimitScope> {
        let (window_seconds, per_form_ip, per_ip) = match bucket {
            FormRateLimitBucket::Read => (
                self.config.read_window_seconds,
                self.config.read_per_form_and_ip,
                self.config.read_per_ip,
            ),
            FormRateLimitBucket::Submit => (
                self.config.submit_window_seconds,
                self.config.submit_per_form_and_ip,
                self.config.submit_per_ip,
            ),
        };
        let now_ms = self.store.now_ms();
        let window_idx = window_index_for(now_ms, window_seconds);
        let ttl = window_seconds.saturating_mul(RATE_LIMIT_TTL_MULTIPLIER);
        let b = bucket.as_str();

        let counters = [
            ClientCounterSpec {
                scope: FormRateLimitScope::FormAndIp,
                limit: per_form_ip,
                ipv6_network_limit: None,
                key_prefix: format!("{}{b}:fi:{form_key}:", self.key_prefix),
                window_index: window_idx,
            },
            ClientCounterSpec {
                scope: FormRateLimitScope::Ip,
                limit: per_ip,
                ipv6_network_limit: None,
                key_prefix: format!("{}{b}:i:", self.key_prefix),
                window_index: window_idx,
            },
        ];

        match count_client_request(self.store.as_ref(), client_ip, ttl, &[], &counters).await {
            Ok(None) => RateLimitDecision::Allowed,
            Ok(Some(refusal)) => RateLimitDecision::RateLimited {
                scope: refusal.scope,
                retry_after_seconds: seconds_until_window_end(now_ms, window_seconds),
                ipv6_network_64: refusal.ipv6_network_64,
                is_first_rejection_in_window: refusal.is_first_refusal_in_window,
            },
            Err(_) => RateLimitDecision::CounterUnavailable,
        }
    }

    /// Enforces `Read` (fail-open) or `Submit` (fail-closed `503`).
    pub async fn enforce(
        &self,
        bucket: FormRateLimitBucket,
        form_key: &str,
        client_ip: &str,
    ) -> Option<Response<Body>> {
        match self.consume(bucket, form_key, client_ip).await {
            RateLimitDecision::Allowed => None,
            RateLimitDecision::RateLimited {
                retry_after_seconds,
                ..
            } => {
                let msg = match bucket {
                    FormRateLimitBucket::Read => "Too many requests. Please try again later.",
                    FormRateLimitBucket::Submit => {
                        "Too many submissions from your network. Please wait a few minutes and try again."
                    }
                };
                Some(build_rate_limit_response(
                    StatusCode::TOO_MANY_REQUESTS,
                    msg,
                    Some(retry_after_seconds),
                ))
            }
            RateLimitDecision::CounterUnavailable => match bucket {
                FormRateLimitBucket::Read => None, // fail-open
                FormRateLimitBucket::Submit => Some(build_rate_limit_response(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Submissions cannot be accepted right now. Please try again in a few minutes.",
                    None,
                )),
            },
        }
    }

    /// Post-validation per-form hourly submission ceiling (`60/form/hr`, fail-closed `503`).
    pub async fn reserve_form_submission(
        &self,
        share_key: Option<&str>,
    ) -> RateLimitDecision<FormRateLimitScope> {
        let form_key = Self::resolve_form_key(share_key);
        let now_ms = self.store.now_ms();
        let win = self.config.submit_per_form_window_seconds;
        let idx = window_index_for(now_ms, win);
        let ttl = win.saturating_mul(RATE_LIMIT_TTL_MULTIPLIER);
        let key = format!("{}submit:f:{form_key}:{idx}", self.key_prefix);

        match self.store.increment_by(&key, 1, ttl).await {
            Ok(count) if count > self.config.submit_per_form_limit => {
                RateLimitDecision::RateLimited {
                    scope: FormRateLimitScope::Form,
                    retry_after_seconds: seconds_until_window_end(now_ms, win),
                    ipv6_network_64: None,
                    is_first_rejection_in_window: count == self.config.submit_per_form_limit + 1,
                }
            }
            Ok(_) => RateLimitDecision::Allowed,
            Err(_) => RateLimitDecision::CounterUnavailable,
        }
    }

    /// Hourly per-form file byte allowance (`200 MiB/form/hr`, fail-closed `503`).
    /// Rolls back the increment when `bytes` would exceed the remaining allowance.
    pub async fn reserve_form_file_bytes(
        &self,
        share_key: Option<&str>,
        bytes: u64,
    ) -> RateLimitDecision<FormRateLimitScope> {
        if bytes == 0 {
            return RateLimitDecision::Allowed;
        }
        let form_key = Self::resolve_form_key(share_key);
        let now_ms = self.store.now_ms();
        let win = self.config.file_window_seconds;
        let idx = window_index_for(now_ms, win);
        let ttl = win.saturating_mul(RATE_LIMIT_TTL_MULTIPLIER);
        let key = format!("{}submit:fb:{form_key}:{idx}", self.key_prefix);

        match self.store.increment_by(&key, bytes, ttl).await {
            Ok(total) if total > self.config.file_limit_bytes => {
                let _ = self.store.decrement_by(&key, bytes, ttl).await;
                RateLimitDecision::RateLimited {
                    scope: FormRateLimitScope::Form,
                    retry_after_seconds: seconds_until_window_end(now_ms, win),
                    ipv6_network_64: None,
                    is_first_rejection_in_window: total.saturating_sub(bytes)
                        <= self.config.file_limit_bytes,
                }
            }
            Ok(_) => RateLimitDecision::Allowed,
            Err(_) => RateLimitDecision::CounterUnavailable,
        }
    }
}

// ============================================================================
// 3. McpOAuthRateLimit (`mcpoauth:rl:`, 15m)
// ============================================================================

/// Buckets for `McpOAuthRateLimit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum McpOAuthRateLimitBucket {
    /// `authorize` (300/15m, fail-open).
    Authorize,
    /// `token` (1200/15m, fail-open).
    Token,
    /// `register` (60/15m, **fail-closed `503`**).
    Register,
    /// `revoke` (600/15m, fail-open).
    Revoke,
    /// `consent` (600/15m, fail-open).
    Consent,
    /// `mcp-request` (3000/IP + 1500/SHA-256 credential key, fail-open).
    McpRequest,
}

impl RateLimitScopeName for McpOAuthRateLimitBucket {
    fn scope_name(&self) -> &'static str {
        self.as_str()
    }
}

impl McpOAuthRateLimitBucket {
    /// Exact wire/Redis bucket name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Authorize => "authorize",
            Self::Token => "token",
            Self::Register => "register",
            Self::Revoke => "revoke",
            Self::Consent => "consent",
            Self::McpRequest => "mcp-request",
        }
    }

    /// Returns `true` for buckets that fail closed (`503`) on store outage (`Register`).
    pub fn fails_closed(self) -> bool {
        matches!(self, Self::Register)
    }
}

/// Configuration for `McpOAuthRateLimit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpOAuthRateLimitConfig {
    /// Window for `McpRequest` (default `900s`).
    pub mcp_request_window_seconds: u64,
    /// Per-IP limit for `McpRequest` (default `3000`).
    pub mcp_request_per_ip: u64,
    /// Per-credential SHA-256 hash limit for `McpRequest` (default `1500`).
    pub mcp_request_per_key: u64,
}

impl Default for McpOAuthRateLimitConfig {
    fn default() -> Self {
        Self::from_env(&EnvSource::new())
    }
}

impl McpOAuthRateLimitConfig {
    /// Parses `MCP_REQUEST_RATE_LIMIT_*` overrides from `env`.
    pub fn from_env(env: &EnvSource) -> Self {
        Self {
            mcp_request_window_seconds: parse_pos_u64(
                env,
                "MCP_REQUEST_RATE_LIMIT_WINDOW_SECONDS",
                15 * 60,
            ),
            mcp_request_per_ip: parse_pos_u64(
                env,
                "MCP_REQUEST_RATE_LIMIT_PER_IP_PER_WINDOW",
                3000,
            ),
            mcp_request_per_key: parse_pos_u64(
                env,
                "MCP_REQUEST_RATE_LIMIT_PER_KEY_PER_WINDOW",
                1500,
            ),
        }
    }
}

/// MCP OAuth & JSON-RPC rate limiter (`mcpoauth:rl:`).
#[derive(Debug, Clone)]
pub struct McpOAuthRateLimit {
    /// Redis/store key prefix (`"mcpoauth:rl:"`).
    pub key_prefix: &'static str,
    store: Arc<dyn RateLimitStore>,
    config: McpOAuthRateLimitConfig,
}

impl McpOAuthRateLimit {
    /// Exact key prefix matching `McpOAuthRateLimit.ts`.
    pub const KEY_PREFIX: &'static str = "mcpoauth:rl:";

    /// Creates a new `McpOAuthRateLimit`.
    pub fn new(store: Arc<dyn RateLimitStore>, config: McpOAuthRateLimitConfig) -> Self {
        Self {
            key_prefix: Self::KEY_PREFIX,
            store,
            config,
        }
    }

    /// Returns `(window_seconds, per_ip_limit, optional_per_key_limit)`.
    pub fn bucket_limits(&self, bucket: McpOAuthRateLimitBucket) -> (u64, u64, Option<u64>) {
        match bucket {
            McpOAuthRateLimitBucket::Authorize => (15 * 60, 300, None),
            McpOAuthRateLimitBucket::Token => (15 * 60, 1200, None),
            McpOAuthRateLimitBucket::Register => (15 * 60, 60, None),
            McpOAuthRateLimitBucket::Revoke => (15 * 60, 600, None),
            McpOAuthRateLimitBucket::Consent => (15 * 60, 600, None),
            McpOAuthRateLimitBucket::McpRequest => (
                self.config.mcp_request_window_seconds,
                self.config.mcp_request_per_ip,
                Some(self.config.mcp_request_per_key),
            ),
        }
    }

    /// Derives a 32-hex-char SHA-256 identifier from `x-api-key`, `apikey`, or
    /// `Authorization: Bearer <token>` so raw credentials are never written to Redis keys.
    pub fn resolve_credential_key(headers: &HeaderMap) -> Option<String> {
        let single = |name: &str| -> Option<String> {
            headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        };

        let credential = match single("x-api-key").or_else(|| single("apikey")) {
            Some(key) => key,
            None => {
                let auth = single("authorization")?;
                bearer_token(&auth).unwrap_or(&auth).to_string()
            }
        };
        let digest = hex::encode(Sha256::digest(credential.as_bytes()));
        Some(digest[..32].to_string())
    }

    /// Consumes one request in `bucket` for `client_ip` and optional hashed `credential_key`.
    pub async fn consume(
        &self,
        bucket: McpOAuthRateLimitBucket,
        client_ip: &str,
        credential_key: Option<&str>,
    ) -> RateLimitDecision<McpOAuthRateLimitBucket> {
        let (window_seconds, ip_limit, per_key_limit) = self.bucket_limits(bucket);
        let now_ms = self.store.now_ms();
        let window_idx = window_index_for(now_ms, window_seconds);
        let ttl = window_seconds.saturating_mul(RATE_LIMIT_TTL_MULTIPLIER);
        let b = bucket.as_str();

        let mut fixed = Vec::new();
        if let (Some(key_limit), Some(cred)) = (per_key_limit, credential_key) {
            fixed.push(FixedCounterSpec {
                scope: bucket,
                key: format!("{}{b}:key:{cred}:{window_idx}", self.key_prefix),
                limit: key_limit,
            });
        }

        let counters = [ClientCounterSpec {
            scope: bucket,
            limit: ip_limit,
            ipv6_network_limit: None,
            key_prefix: format!("{}{b}:", self.key_prefix),
            window_index: window_idx,
        }];

        match count_client_request(self.store.as_ref(), client_ip, ttl, &fixed, &counters).await {
            Ok(None) => RateLimitDecision::Allowed,
            Ok(Some(refusal)) => RateLimitDecision::RateLimited {
                scope: refusal.scope,
                retry_after_seconds: seconds_until_window_end(now_ms, window_seconds),
                ipv6_network_64: refusal.ipv6_network_64,
                is_first_rejection_in_window: refusal.is_first_refusal_in_window,
            },
            Err(_) => RateLimitDecision::CounterUnavailable,
        }
    }

    /// Enforces the bucket (`Register` fails closed `503`; all others fail open),
    /// refusing as the route Node mounts the bucket on refuses
    /// (`McpOAuthRateLimit.getMiddleware`'s `onRejected`):
    ///
    /// - `Authorize`: the authorization page's plain text, never stored
    ///   (`rejectAuthorization` in `OAuthRoutes.ts`);
    /// - `Token`, `Register`, `Revoke`: the OAuth back-channel's
    ///   `{ error, error_description }`, never stored (`rejectAsOAuthError`);
    /// - `Consent`: the API's own `{ message }` (`rejectAsApiError`);
    /// - `McpRequest`: a JSON-RPC error (`RouteHandler.ts`).
    ///
    /// A `429` carries `Retry-After`, which Node's middleware sets before the
    /// route refuses. Only `Register` fails closed, and its route refuses as the
    /// OAuth back-channel does.
    pub async fn enforce(
        &self,
        bucket: McpOAuthRateLimitBucket,
        client_ip: &str,
        credential_key: Option<&str>,
    ) -> Option<Response<Body>> {
        match self.consume(bucket, client_ip, credential_key).await {
            RateLimitDecision::Allowed => None,
            RateLimitDecision::RateLimited {
                retry_after_seconds,
                ..
            } => {
                let mut refusal = mcp_oauth_too_many_requests(bucket);
                refusal.headers_mut().insert(
                    header::RETRY_AFTER,
                    HeaderValue::from(retry_after_seconds.max(1)),
                );
                Some(refusal)
            }
            RateLimitDecision::CounterUnavailable => bucket.fails_closed().then(|| {
                mcp_oauth_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "temporarily_unavailable",
                    "The authorization server is temporarily unavailable. Please try again later.",
                )
            }),
        }
    }
}

/// What every MCP OAuth route says when it refuses for too many requests
/// (`TOO_MANY_REQUESTS_DESCRIPTION` in `OAuthRoutes.ts`).
const MCP_OAUTH_TOO_MANY_REQUESTS: &str = "Too many requests. Please try again later.";

/// The `429` the route `bucket` is mounted on answers in Node, without its
/// `Retry-After`.
fn mcp_oauth_too_many_requests(bucket: McpOAuthRateLimitBucket) -> Response<Body> {
    match bucket {
        McpOAuthRateLimitBucket::Authorize => {
            let mut refusal = (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                MCP_OAUTH_TOO_MANY_REQUESTS,
            )
                .into_response();
            set_oauth_no_store(refusal.headers_mut());
            refusal
        }
        McpOAuthRateLimitBucket::Token
        | McpOAuthRateLimitBucket::Register
        | McpOAuthRateLimitBucket::Revoke => mcp_oauth_error(
            StatusCode::TOO_MANY_REQUESTS,
            "too_many_requests",
            MCP_OAUTH_TOO_MANY_REQUESTS,
        ),
        McpOAuthRateLimitBucket::Consent => build_rate_limit_response(
            StatusCode::TOO_MANY_REQUESTS,
            MCP_OAUTH_TOO_MANY_REQUESTS,
            None,
        ),
        McpOAuthRateLimitBucket::McpRequest => (
            StatusCode::TOO_MANY_REQUESTS,
            Json(serde_json::json!({
                "jsonrpc": "2.0",
                "error": {
                    "code": -32000,
                    "message": "Too many MCP requests. Please try again later.",
                },
                "id": null,
            })),
        )
            .into_response(),
    }
}

/// An OAuth back-channel error as `OAuthHttp.sendError` answers it: its
/// `{ error, error_description }`, never stored.
fn mcp_oauth_error(status: StatusCode, error: &str, description: &str) -> Response<Body> {
    let mut refusal = (
        status,
        Json(serde_json::json!({ "error": error, "error_description": description })),
    )
        .into_response();
    set_oauth_no_store(refusal.headers_mut());
    refusal
}

/// `OAuthHttp.setNoStore`.
fn set_oauth_no_store(headers: &mut HeaderMap) {
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
}

// ============================================================================
// 4. OnCallCalendarFeedRateLimit (`oncal:rl:`, 60s, fail-open)
// ============================================================================

/// Scopes for `OnCallCalendarFeedRateLimit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnCallCalendarFeedRateLimitScope {
    /// Per `hash16(token)` + client IP (default `60/min`).
    Token,
    /// Per client IP (default `3000/min`).
    Ip,
}

rate_limit_scope_names!(OnCallCalendarFeedRateLimitScope { Token => "token", Ip => "ip" });

/// Configuration for `OnCallCalendarFeedRateLimit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OnCallCalendarFeedRateLimitConfig {
    /// Fixed window seconds (default `60`).
    pub window_seconds: u64,
    /// Requests per `(hash16(token), IP)` per window (default `60`).
    pub per_token_limit: u64,
    /// Requests per IP per window (default `3000`).
    pub per_ip_limit: u64,
}

impl Default for OnCallCalendarFeedRateLimitConfig {
    fn default() -> Self {
        Self::from_env(&EnvSource::new())
    }
}

impl OnCallCalendarFeedRateLimitConfig {
    /// Parses `ON_CALL_CALENDAR_FEED_RATE_LIMIT_*` overrides from `env`, as
    /// `EnvironmentConfig` reads them with `parsePositiveIntegerFromEnv`: a whole
    /// number above 0, as `Number()` reads it, so `1e2` is 100.
    pub fn from_env(env: &EnvSource) -> Self {
        let read =
            |key: &str, default: u64| parse_whole_number(env, key, default, Least::MoreThanZero);
        Self {
            window_seconds: read("ON_CALL_CALENDAR_FEED_RATE_LIMIT_WINDOW_SECONDS", 60),
            per_token_limit: read("ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_TOKEN_PER_WINDOW", 60),
            per_ip_limit: read("ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_IP_PER_WINDOW", 3000),
        }
    }
}

/// Fail-open rate limiter for public on-call calendar `.ics` feed routes (`oncal:rl:`).
#[derive(Debug, Clone)]
pub struct OnCallCalendarFeedRateLimit {
    /// Redis/store key prefix (`"oncal:rl:"`).
    pub key_prefix: &'static str,
    store: Arc<dyn RateLimitStore>,
    config: OnCallCalendarFeedRateLimitConfig,
}

impl OnCallCalendarFeedRateLimit {
    /// Exact key prefix matching `OnCallCalendarFeedRateLimit.ts`.
    pub const KEY_PREFIX: &'static str = "oncal:rl:";

    /// Creates a new `OnCallCalendarFeedRateLimit`.
    pub fn new(store: Arc<dyn RateLimitStore>, config: OnCallCalendarFeedRateLimitConfig) -> Self {
        Self {
            key_prefix: Self::KEY_PREFIX,
            store,
            config,
        }
    }

    /// Validates token shape `^[A-Za-z0-9_-]{43}$` and returns `t:<sha256_hex[..16]>`,
    /// `"none"` when missing/blank, or `"invalid"` for malformed tokens.
    pub fn resolve_token_key(raw_token: Option<&str>) -> String {
        let Some(trimmed) = raw_token.map(js_trim).filter(|s| !s.is_empty()) else {
            return "none".to_string();
        };
        if Self::is_valid_feed_token(trimmed) {
            Self::hash_token(trimmed)
        } else {
            "invalid".to_string()
        }
    }

    /// Returns `true` iff `token` matches `^[A-Za-z0-9_-]{43}$`.
    pub fn is_valid_feed_token(token: &str) -> bool {
        token.len() == 43
            && token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    }

    /// Hashes a validated token into `t:<16 hex chars of SHA-256>`.
    pub fn hash_token(token: &str) -> String {
        let digest = hex::encode(Sha256::digest(token.as_bytes()));
        format!("t:{}", &digest[..16])
    }

    /// Consumes one calendar feed request against token+IP and IP counters.
    pub async fn consume(
        &self,
        token_key: &str,
        client_ip: &str,
    ) -> RateLimitDecision<OnCallCalendarFeedRateLimitScope> {
        let now_ms = self.store.now_ms();
        let win = self.config.window_seconds;
        let idx = window_index_for(now_ms, win);
        let ttl = win.saturating_mul(RATE_LIMIT_TTL_MULTIPLIER);

        let counters = [
            ClientCounterSpec {
                scope: OnCallCalendarFeedRateLimitScope::Token,
                limit: self.config.per_token_limit,
                ipv6_network_limit: None,
                key_prefix: format!("{}t:{token_key}:", self.key_prefix),
                window_index: idx,
            },
            ClientCounterSpec {
                scope: OnCallCalendarFeedRateLimitScope::Ip,
                limit: self.config.per_ip_limit,
                ipv6_network_limit: None,
                key_prefix: format!("{}i:", self.key_prefix),
                window_index: idx,
            },
        ];

        match count_client_request(self.store.as_ref(), client_ip, ttl, &[], &counters).await {
            Ok(None) => RateLimitDecision::Allowed,
            Ok(Some(refusal)) => RateLimitDecision::RateLimited {
                scope: refusal.scope,
                retry_after_seconds: seconds_until_window_end(now_ms, win),
                ipv6_network_64: refusal.ipv6_network_64,
                is_first_rejection_in_window: refusal.is_first_refusal_in_window,
            },
            Err(_) => RateLimitDecision::CounterUnavailable,
        }
    }

    /// Enforces the calendar feed limiter (fail-open on store outage).
    pub async fn enforce(&self, token_key: &str, client_ip: &str) -> Option<Response<Body>> {
        match self.consume(token_key, client_ip).await {
            RateLimitDecision::Allowed | RateLimitDecision::CounterUnavailable => None,
            RateLimitDecision::RateLimited {
                retry_after_seconds,
                ..
            } => Some(build_rate_limit_response(
                StatusCode::TOO_MANY_REQUESTS,
                "Too many requests. Please try again later.",
                Some(retry_after_seconds),
            )),
        }
    }
}

// ============================================================================
// 4b. SecurityBlocklistFeedRateLimit (`blfeed:rl:`, 60s, fail-open)
// ============================================================================

/// Scopes for `SecurityBlocklistFeedRateLimit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecurityBlocklistFeedRateLimitScope {
    /// The feed's counter, per address: what one firewall gets.
    Feed,
    /// The address's own counter, across feeds.
    Ip,
}

rate_limit_scope_names!(SecurityBlocklistFeedRateLimitScope { Feed => "feed", Ip => "ip" });

/// What a firewall that fetches a feed too often is told
/// (`SecurityBlocklistFeedRateLimit.RATE_LIMITED_MESSAGE`).
pub const SECURITY_BLOCKLIST_FEED_RATE_LIMITED_MESSAGE: &str = "This feed was fetched too often from your address. Fetch it at most once a minute; the firewall keeps the list it has until then.";

/// Fail-open limiter of the blocklist feed routes, which a firewall reads with no session and
/// no API key (`SecurityBlocklistFeedRateLimit.ts`): 60 fetches a minute per feed and address,
/// and 600 a minute per address across feeds, so stepping through feed ids buys no fresh
/// allowance. Keyed by the feed's id, which is in every feed URL, never by a secret. When the
/// counters cannot be reached every fetch goes on: the secret still guards the feed.
#[derive(Debug, Clone)]
pub struct SecurityBlocklistFeedRateLimit {
    store: Arc<dyn RateLimitStore>,
}

impl SecurityBlocklistFeedRateLimit {
    /// Key prefix (`blfeed:rl:`).
    pub const KEY_PREFIX: &'static str = "blfeed:rl:";
    /// The fixed window (`SECURITY_BLOCKLIST_FEED_RATE_LIMIT_WINDOW_SECONDS`).
    pub const WINDOW_SECONDS: u64 = 60;
    /// Fetches of one feed from one address per window
    /// (`SECURITY_BLOCKLIST_FEED_RATE_LIMIT_PER_FEED`).
    pub const PER_FEED: u64 = 60;
    /// Fetches from one address per window, across feeds
    /// (`SECURITY_BLOCKLIST_FEED_RATE_LIMIT_PER_IP`).
    pub const PER_IP: u64 = 600;

    /// Counts in `store`.
    pub fn new(store: Arc<dyn RateLimitStore>) -> Self {
        Self { store }
    }

    /// The feed a request names, as a key segment (`resolveFeedKey`): its id in lower case,
    /// or one shared bucket, `invalid`, for a path whose feed id is no UUID.
    pub fn resolve_feed_key(raw_feed_id: &str) -> String {
        let trimmed = raw_feed_id.trim();
        // `ObjectID.isValidUUID`: eight, four, four, four and twelve hex digits, joined by `-`.
        let is_uuid = trimmed.len() == 36
            && trimmed.char_indices().all(|(at, c)| match at {
                8 | 13 | 18 | 23 => c == '-',
                _ => c.is_ascii_hexdigit(),
            });
        if is_uuid {
            trimmed.to_ascii_lowercase()
        } else {
            "invalid".to_string()
        }
    }

    /// Counts one fetch on both counters (`consume`), either of which refuses it.
    pub async fn consume(
        &self,
        feed_key: &str,
        client_ip: &str,
    ) -> RateLimitDecision<SecurityBlocklistFeedRateLimitScope> {
        let now_ms = self.store.now_ms();
        let win = Self::WINDOW_SECONDS;
        let idx = window_index_for(now_ms, win);
        let ttl = win.saturating_mul(RATE_LIMIT_TTL_MULTIPLIER);
        let counters = [
            ClientCounterSpec {
                scope: SecurityBlocklistFeedRateLimitScope::Feed,
                limit: Self::PER_FEED,
                ipv6_network_limit: None,
                key_prefix: format!("{}f:{feed_key}:", Self::KEY_PREFIX),
                window_index: idx,
            },
            ClientCounterSpec {
                scope: SecurityBlocklistFeedRateLimitScope::Ip,
                limit: Self::PER_IP,
                ipv6_network_limit: None,
                key_prefix: format!("{}i:", Self::KEY_PREFIX),
                window_index: idx,
            },
        ];
        match count_client_request(self.store.as_ref(), client_ip, ttl, &[], &counters).await {
            Ok(None) => RateLimitDecision::Allowed,
            Ok(Some(refusal)) => RateLimitDecision::RateLimited {
                scope: refusal.scope,
                retry_after_seconds: seconds_until_window_end(now_ms, win),
                ipv6_network_64: refusal.ipv6_network_64,
                is_first_rejection_in_window: refusal.is_first_refusal_in_window,
            },
            Err(_) => RateLimitDecision::CounterUnavailable,
        }
    }
}

// ============================================================================
// 5. PublicDashboardRateLimit (`pdash:rl:` / `pspage:rl:`)
// ============================================================================

/// Buckets for `PublicDashboardRateLimit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublicDashboardRateLimitBucket {
    /// Public dashboard reads (`pdash:rl:`, 60s, 600/1800, fail-open).
    Read,
    /// Public dashboard PromQL queries (`pdash:rl:`, 60s, 240/480, fail-open).
    PromQl,
    /// Public dashboard master password (`pdash:rl:`, 15m, 15/45, **fail-closed `503`**).
    MasterPassword,
    /// Status page master password (`pspage:rl:`, 15m, 15/45, **fail-closed `503`**).
    StatusPageMasterPassword,
}

impl PublicDashboardRateLimitBucket {
    /// Exact wire/Redis bucket name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::PromQl => "promql",
            Self::MasterPassword => "master-password",
            Self::StatusPageMasterPassword => "status-page-master-password",
        }
    }

    /// Exact surface Redis prefix (`pdash:rl:` vs `pspage:rl:`).
    pub fn key_prefix(self) -> &'static str {
        match self {
            Self::StatusPageMasterPassword => "pspage:rl:",
            Self::Read | Self::PromQl | Self::MasterPassword => "pdash:rl:",
        }
    }

    /// Resource tag (`"d"` for dashboard, `"s"` for status page).
    pub fn resource_tag(self) -> &'static str {
        match self {
            Self::StatusPageMasterPassword => "s",
            Self::Read | Self::PromQl | Self::MasterPassword => "d",
        }
    }

    /// Returns `true` for password-attempt buckets that fail closed (`503`).
    pub fn fails_closed(self) -> bool {
        matches!(self, Self::MasterPassword | Self::StatusPageMasterPassword)
    }
}

/// Scopes for `PublicDashboardRateLimit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublicDashboardRateLimitScope {
    /// Per dashboard or status page + client IP.
    Dashboard,
    /// Per client IP across all dashboards / status pages.
    Ip,
}

rate_limit_scope_names!(PublicDashboardRateLimitScope { Dashboard => "dashboard", Ip => "ip" });

/// Configuration for all 4 `PublicDashboardRateLimit` buckets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublicDashboardRateLimitConfig {
    /// Read window seconds (default `60`).
    pub read_window_seconds: u64,
    /// Read per-dashboard limit (default `600`).
    pub read_per_resource: u64,
    /// Read per-IP limit (default `1800`).
    pub read_per_ip: u64,
    /// PromQL window seconds (default `60`).
    pub promql_window_seconds: u64,
    /// PromQL per-dashboard limit (default `240`).
    pub promql_per_resource: u64,
    /// PromQL per-IP limit (default `480`).
    pub promql_per_ip: u64,
    /// Dashboard master-password window seconds (default `900`).
    pub master_password_window_seconds: u64,
    /// Dashboard master-password per-dashboard limit (default `15`).
    pub master_password_per_resource: u64,
    /// Dashboard master-password per-IP limit (default `45`).
    pub master_password_per_ip: u64,
    /// Status page master-password window seconds (default `900`).
    pub status_page_master_password_window_seconds: u64,
    /// Status page master-password per-status-page limit (default `15`).
    pub status_page_master_password_per_resource: u64,
    /// Status page master-password per-IP limit (default `45`).
    pub status_page_master_password_per_ip: u64,
}

impl Default for PublicDashboardRateLimitConfig {
    fn default() -> Self {
        Self::from_env(&EnvSource::new())
    }
}

impl PublicDashboardRateLimitConfig {
    /// Parses all public dashboard and status-page master-password env vars.
    pub fn from_env(env: &EnvSource) -> Self {
        Self {
            read_window_seconds: parse_pos_u64(
                env,
                "PUBLIC_DASHBOARD_RATE_LIMIT_WINDOW_SECONDS",
                60,
            ),
            read_per_resource: parse_pos_u64(
                env,
                "PUBLIC_DASHBOARD_RATE_LIMIT_PER_DASHBOARD_PER_WINDOW",
                600,
            ),
            read_per_ip: parse_pos_u64(env, "PUBLIC_DASHBOARD_RATE_LIMIT_PER_IP_PER_WINDOW", 1800),
            promql_window_seconds: parse_pos_u64(
                env,
                "PUBLIC_DASHBOARD_PROMQL_RATE_LIMIT_WINDOW_SECONDS",
                60,
            ),
            promql_per_resource: parse_pos_u64(
                env,
                "PUBLIC_DASHBOARD_PROMQL_RATE_LIMIT_PER_DASHBOARD_PER_WINDOW",
                240,
            ),
            promql_per_ip: parse_pos_u64(
                env,
                "PUBLIC_DASHBOARD_PROMQL_RATE_LIMIT_PER_IP_PER_WINDOW",
                480,
            ),
            master_password_window_seconds: parse_pos_u64(
                env,
                "PUBLIC_DASHBOARD_MASTER_PASSWORD_RATE_LIMIT_WINDOW_SECONDS",
                15 * 60,
            ),
            master_password_per_resource: parse_pos_u64(
                env,
                "PUBLIC_DASHBOARD_MASTER_PASSWORD_RATE_LIMIT_PER_DASHBOARD_PER_WINDOW",
                15,
            ),
            master_password_per_ip: parse_pos_u64(
                env,
                "PUBLIC_DASHBOARD_MASTER_PASSWORD_RATE_LIMIT_PER_IP_PER_WINDOW",
                45,
            ),
            status_page_master_password_window_seconds: parse_pos_u64(
                env,
                "STATUS_PAGE_MASTER_PASSWORD_RATE_LIMIT_WINDOW_SECONDS",
                15 * 60,
            ),
            status_page_master_password_per_resource: parse_pos_u64(
                env,
                "STATUS_PAGE_MASTER_PASSWORD_RATE_LIMIT_PER_STATUS_PAGE_PER_WINDOW",
                15,
            ),
            status_page_master_password_per_ip: parse_pos_u64(
                env,
                "STATUS_PAGE_MASTER_PASSWORD_RATE_LIMIT_PER_IP_PER_WINDOW",
                45,
            ),
        }
    }
}

/// Public dashboard & status page master-password rate limiter (`pdash:rl:` / `pspage:rl:`).
#[derive(Debug, Clone)]
pub struct PublicDashboardRateLimit {
    store: Arc<dyn RateLimitStore>,
    config: PublicDashboardRateLimitConfig,
}

impl PublicDashboardRateLimit {
    /// Creates a new `PublicDashboardRateLimit`.
    pub fn new(store: Arc<dyn RateLimitStore>, config: PublicDashboardRateLimitConfig) -> Self {
        Self { store, config }
    }

    /// Normalizes a dashboard id or domain into `id:<uuid>`, `dom:<domain>`, `"none"`, or `"invalid"`.
    pub fn resolve_dashboard_key(raw: Option<&str>) -> String {
        let Some(trimmed) = raw.map(js_trim).filter(|s| !s.is_empty()) else {
            return "none".to_string();
        };
        if is_hyphenated_uuid(trimmed) {
            return format!("id:{}", trimmed.to_ascii_lowercase());
        }
        if is_valid_domain_name(trimmed) {
            return format!("dom:{}", trimmed.to_ascii_lowercase());
        }
        "invalid".to_string()
    }

    /// Normalizes a status page id into `id:<uuid>`, `"none"`, or `"invalid"`.
    pub fn resolve_status_page_key(raw: Option<&str>) -> String {
        let Some(trimmed) = raw.map(js_trim).filter(|s| !s.is_empty()) else {
            return "none".to_string();
        };
        if is_hyphenated_uuid(trimmed) {
            format!("id:{}", trimmed.to_ascii_lowercase())
        } else {
            "invalid".to_string()
        }
    }

    /// Consumes one request in `bucket` for `(resource_key, client_ip)`.
    pub async fn consume(
        &self,
        bucket: PublicDashboardRateLimitBucket,
        resource_key: &str,
        client_ip: &str,
    ) -> RateLimitDecision<PublicDashboardRateLimitScope> {
        let (win, per_res, per_ip) = match bucket {
            PublicDashboardRateLimitBucket::Read => (
                self.config.read_window_seconds,
                self.config.read_per_resource,
                self.config.read_per_ip,
            ),
            PublicDashboardRateLimitBucket::PromQl => (
                self.config.promql_window_seconds,
                self.config.promql_per_resource,
                self.config.promql_per_ip,
            ),
            PublicDashboardRateLimitBucket::MasterPassword => (
                self.config.master_password_window_seconds,
                self.config.master_password_per_resource,
                self.config.master_password_per_ip,
            ),
            PublicDashboardRateLimitBucket::StatusPageMasterPassword => (
                self.config.status_page_master_password_window_seconds,
                self.config.status_page_master_password_per_resource,
                self.config.status_page_master_password_per_ip,
            ),
        };
        let now_ms = self.store.now_ms();
        let idx = window_index_for(now_ms, win);
        let ttl = win.saturating_mul(RATE_LIMIT_TTL_MULTIPLIER);
        let prefix = bucket.key_prefix();
        let b = bucket.as_str();
        let tag = bucket.resource_tag();

        let counters = [
            ClientCounterSpec {
                scope: PublicDashboardRateLimitScope::Dashboard,
                limit: per_res,
                ipv6_network_limit: None,
                key_prefix: format!("{prefix}{b}:{tag}:{resource_key}:"),
                window_index: idx,
            },
            ClientCounterSpec {
                scope: PublicDashboardRateLimitScope::Ip,
                limit: per_ip,
                ipv6_network_limit: None,
                key_prefix: format!("{prefix}{b}:i:"),
                window_index: idx,
            },
        ];

        match count_client_request(self.store.as_ref(), client_ip, ttl, &[], &counters).await {
            Ok(None) => RateLimitDecision::Allowed,
            Ok(Some(refusal)) => RateLimitDecision::RateLimited {
                scope: refusal.scope,
                retry_after_seconds: seconds_until_window_end(now_ms, win),
                ipv6_network_64: refusal.ipv6_network_64,
                is_first_rejection_in_window: refusal.is_first_refusal_in_window,
            },
            Err(_) => RateLimitDecision::CounterUnavailable,
        }
    }

    /// Enforces the bucket (`Read`/`PromQl` fail-open; master-password buckets fail-closed `503`).
    pub async fn enforce(
        &self,
        bucket: PublicDashboardRateLimitBucket,
        resource_key: &str,
        client_ip: &str,
    ) -> Option<Response<Body>> {
        match self.consume(bucket, resource_key, client_ip).await {
            RateLimitDecision::Allowed => None,
            RateLimitDecision::RateLimited {
                retry_after_seconds,
                ..
            } => {
                let msg = if bucket.fails_closed() {
                    "Too many password attempts. Please try again later."
                } else {
                    "Too many requests. Please try again later."
                };
                Some(build_rate_limit_response(
                    StatusCode::TOO_MANY_REQUESTS,
                    msg,
                    Some(retry_after_seconds),
                ))
            }
            RateLimitDecision::CounterUnavailable => {
                if bucket.fails_closed() {
                    Some(build_rate_limit_response(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Unable to verify the password right now. Please try again shortly.",
                        None,
                    ))
                } else {
                    None
                }
            }
        }
    }
}

fn is_valid_domain_name(value: &str) -> bool {
    if value.is_empty() || value.len() > 253 || !value.contains('.') {
        return false;
    }
    value.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

// ============================================================================
// 6. SubscriberNotificationPreviewRateLimit (`subnotifpreview:rl:`, 10m, 60/user, fail-open)
// 7. SubscriberNotificationTestSendRateLimit (`subnotiftest:rl:`, 15m, 10/user, fail-closed 503)
// ============================================================================

/// Scope for per-user subscriber notification rate limiters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubscriberNotificationRateLimitScope {
    /// Per signed-in user ID.
    User,
}

rate_limit_scope_names!(SubscriberNotificationRateLimitScope { User => "user" });

/// Resolves a user ID key identically for preview and test-send limiters, as
/// `SubscriberNotificationTestSendRateLimit.resolveUserKey` does: `"anonymous"` with no
/// user, and otherwise the id in lower case when that is a UUID, `"invalid"` when not. The
/// id is not trimmed.
pub fn resolve_subscriber_notification_user_key(user_id: Option<&str>) -> String {
    let Some(user_id) = user_id else {
        return "anonymous".to_string();
    };
    let key = user_id.to_lowercase();
    if is_hyphenated_uuid(&key) {
        key
    } else {
        "invalid".to_string()
    }
}

/// Fail-open rate limiter for subscriber notification previews (`subnotifpreview:rl:`, 10m, 60/user).
#[derive(Debug, Clone)]
pub struct SubscriberNotificationPreviewRateLimit {
    /// Redis/store key prefix (`"subnotifpreview:rl:"`).
    pub key_prefix: &'static str,
    /// Fixed window seconds (`600`).
    pub window_seconds: u64,
    /// Maximum previews per user per window (`60`).
    pub per_user_limit: u64,
    store: Arc<dyn RateLimitStore>,
}

impl SubscriberNotificationPreviewRateLimit {
    /// Exact key prefix matching `SubscriberNotificationPreviewRateLimit.ts`.
    pub const KEY_PREFIX: &'static str = "subnotifpreview:rl:";
    /// Default window seconds (10 minutes).
    pub const DEFAULT_WINDOW_SECONDS: u64 = 10 * 60;
    /// Default per-user limit.
    pub const DEFAULT_PER_USER_LIMIT: u64 = 60;

    /// Creates a new preview limiter with OneUptime defaults.
    pub fn new(store: Arc<dyn RateLimitStore>) -> Self {
        Self {
            key_prefix: Self::KEY_PREFIX,
            window_seconds: Self::DEFAULT_WINDOW_SECONDS,
            per_user_limit: Self::DEFAULT_PER_USER_LIMIT,
            store,
        }
    }

    /// Consumes one preview request for `user_id`.
    pub async fn consume(
        &self,
        user_id: Option<&str>,
    ) -> RateLimitDecision<SubscriberNotificationRateLimitScope> {
        let user_key = resolve_subscriber_notification_user_key(user_id);
        let now_ms = self.store.now_ms();
        let idx = window_index_for(now_ms, self.window_seconds);
        let ttl = self
            .window_seconds
            .saturating_mul(RATE_LIMIT_TTL_MULTIPLIER);
        let key = format!("{}u:{user_key}:{idx}", self.key_prefix);

        match self.store.increment_by(&key, 1, ttl).await {
            Ok(count) if count > self.per_user_limit => RateLimitDecision::RateLimited {
                scope: SubscriberNotificationRateLimitScope::User,
                retry_after_seconds: seconds_until_window_end(now_ms, self.window_seconds),
                ipv6_network_64: None,
                is_first_rejection_in_window: count == self.per_user_limit + 1,
            },
            Ok(_) => RateLimitDecision::Allowed,
            Err(_) => RateLimitDecision::CounterUnavailable,
        }
    }

    /// Enforces preview rate limit (fails open on store outage).
    pub async fn enforce(&self, user_id: Option<&str>) -> Option<Response<Body>> {
        match self.consume(user_id).await {
            RateLimitDecision::Allowed | RateLimitDecision::CounterUnavailable => None,
            RateLimitDecision::RateLimited {
                retry_after_seconds,
                ..
            } => Some(build_rate_limit_response(
                StatusCode::TOO_MANY_REQUESTS,
                "You have previewed notifications too many times in a short while. Please try again in a few minutes.",
                Some(retry_after_seconds),
            )),
        }
    }
}

/// Fail-closed (`503`) rate limiter for subscriber notification test emails
/// (`subnotiftest:rl:`, 15m, 10/user).
#[derive(Debug, Clone)]
pub struct SubscriberNotificationTestSendRateLimit {
    /// Redis/store key prefix (`"subnotiftest:rl:"`).
    pub key_prefix: &'static str,
    /// Fixed window seconds (`900`).
    pub window_seconds: u64,
    /// Maximum test emails per user per window (`10`).
    pub per_user_limit: u64,
    store: Arc<dyn RateLimitStore>,
}

impl SubscriberNotificationTestSendRateLimit {
    /// Exact key prefix matching `SubscriberNotificationTestSendRateLimit.ts`.
    pub const KEY_PREFIX: &'static str = "subnotiftest:rl:";
    /// Default window seconds (15 minutes).
    pub const DEFAULT_WINDOW_SECONDS: u64 = 15 * 60;
    /// Default per-user limit.
    pub const DEFAULT_PER_USER_LIMIT: u64 = 10;

    /// Creates a new test-send limiter with OneUptime defaults.
    pub fn new(store: Arc<dyn RateLimitStore>) -> Self {
        Self {
            key_prefix: Self::KEY_PREFIX,
            window_seconds: Self::DEFAULT_WINDOW_SECONDS,
            per_user_limit: Self::DEFAULT_PER_USER_LIMIT,
            store,
        }
    }

    /// Consumes one test-send request for `user_id`.
    pub async fn consume(
        &self,
        user_id: Option<&str>,
    ) -> RateLimitDecision<SubscriberNotificationRateLimitScope> {
        let user_key = resolve_subscriber_notification_user_key(user_id);
        let now_ms = self.store.now_ms();
        let idx = window_index_for(now_ms, self.window_seconds);
        let ttl = self
            .window_seconds
            .saturating_mul(RATE_LIMIT_TTL_MULTIPLIER);
        let key = format!("{}u:{user_key}:{idx}", self.key_prefix);

        match self.store.increment_by(&key, 1, ttl).await {
            Ok(count) if count > self.per_user_limit => RateLimitDecision::RateLimited {
                scope: SubscriberNotificationRateLimitScope::User,
                retry_after_seconds: seconds_until_window_end(now_ms, self.window_seconds),
                ipv6_network_64: None,
                is_first_rejection_in_window: count == self.per_user_limit + 1,
            },
            Ok(_) => RateLimitDecision::Allowed,
            Err(_) => RateLimitDecision::CounterUnavailable,
        }
    }

    /// Enforces test-send rate limit (fails closed with `503` on store outage).
    pub async fn enforce(&self, user_id: Option<&str>) -> Option<Response<Body>> {
        match self.consume(user_id).await {
            RateLimitDecision::Allowed => None,
            RateLimitDecision::RateLimited {
                retry_after_seconds,
                ..
            } => Some(build_rate_limit_response(
                StatusCode::TOO_MANY_REQUESTS,
                "You have sent yourself too many test emails. Please try again later.",
                Some(retry_after_seconds),
            )),
            RateLimitDecision::CounterUnavailable => Some(build_rate_limit_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "Test emails cannot be sent right now. Please try again in a few minutes.",
                None,
            )),
        }
    }
}

// ============================================================================
// 8. VerificationCodeRateLimit (`notifverify:rl:`, 15m, fail-open)
// ============================================================================

/// Buckets for `VerificationCodeRateLimit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerificationCodeRateLimitBucket {
    /// Submitting a verification code (10 item / 50 user / 150 IP).
    Verify,
    /// Resending a verification code (5 item / 15 user / 45 IP).
    Resend,
    /// Adding a new notification method (5 channel+project / 20 user / 150 IP).
    Add,
}

impl VerificationCodeRateLimitBucket {
    /// Wire/Redis bucket name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Verify => "verify",
            Self::Resend => "resend",
            Self::Add => "add",
        }
    }

    /// Refusal message for `429 Too Many Requests`.
    pub fn refusal_message(self) -> &'static str {
        match self {
            Self::Verify => "Too many verification attempts. Please try again later.",
            Self::Resend => "Too many verification codes requested. Please try again later.",
            Self::Add => "Too many notification methods added. Please try again later.",
        }
    }
}

/// Counter scopes for `VerificationCodeRateLimit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerificationCodeRateLimitScope {
    /// Per channel item (or channel + project for `Add`) and user.
    Item,
    /// Per signed-in user.
    User,
    /// Per client IP (and IPv6 `/64`).
    Ip,
}

rate_limit_scope_names!(VerificationCodeRateLimitScope { Item => "item", User => "user", Ip => "ip" });

/// Thresholds for a single `VerificationCodeRateLimit` bucket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerificationBucketConfig {
    /// Window seconds (default `900`).
    pub window_seconds: u64,
    /// Per-item or per-channel+project limit.
    pub per_item_limit: u64,
    /// Per-user limit.
    pub per_user_limit: u64,
    /// Per-IP limit.
    pub per_ip_limit: u64,
}

/// Configuration for all 3 `VerificationCodeRateLimit` buckets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerificationCodeRateLimitConfig {
    /// `Verify` bucket config (10 / 50 / 150).
    pub verify: VerificationBucketConfig,
    /// `Resend` bucket config (5 / 15 / 45).
    pub resend: VerificationBucketConfig,
    /// `Add` bucket config (5 / 20 / 150).
    pub add: VerificationBucketConfig,
}

impl Default for VerificationCodeRateLimitConfig {
    fn default() -> Self {
        Self::from_env(&EnvSource::new())
    }
}

impl VerificationCodeRateLimitConfig {
    /// Parses `NOTIFICATION_VERIFICATION_*` overrides from `env`.
    pub fn from_env(env: &EnvSource) -> Self {
        Self {
            verify: VerificationBucketConfig {
                window_seconds: parse_pos_u64(
                    env,
                    "NOTIFICATION_VERIFICATION_RATE_LIMIT_WINDOW_SECONDS",
                    15 * 60,
                ),
                per_item_limit: parse_pos_u64(
                    env,
                    "NOTIFICATION_VERIFICATION_RATE_LIMIT_PER_ITEM_PER_WINDOW",
                    10,
                ),
                per_user_limit: parse_pos_u64(
                    env,
                    "NOTIFICATION_VERIFICATION_RATE_LIMIT_PER_USER_PER_WINDOW",
                    50,
                ),
                per_ip_limit: parse_pos_u64(
                    env,
                    "NOTIFICATION_VERIFICATION_RATE_LIMIT_PER_IP_PER_WINDOW",
                    150,
                ),
            },
            resend: VerificationBucketConfig {
                window_seconds: parse_pos_u64(
                    env,
                    "NOTIFICATION_VERIFICATION_RESEND_RATE_LIMIT_WINDOW_SECONDS",
                    15 * 60,
                ),
                per_item_limit: parse_pos_u64(
                    env,
                    "NOTIFICATION_VERIFICATION_RESEND_RATE_LIMIT_PER_ITEM_PER_WINDOW",
                    5,
                ),
                per_user_limit: parse_pos_u64(
                    env,
                    "NOTIFICATION_VERIFICATION_RESEND_RATE_LIMIT_PER_USER_PER_WINDOW",
                    15,
                ),
                per_ip_limit: parse_pos_u64(
                    env,
                    "NOTIFICATION_VERIFICATION_RESEND_RATE_LIMIT_PER_IP_PER_WINDOW",
                    45,
                ),
            },
            add: VerificationBucketConfig {
                window_seconds: parse_pos_u64(
                    env,
                    "NOTIFICATION_VERIFICATION_ADD_RATE_LIMIT_WINDOW_SECONDS",
                    15 * 60,
                ),
                per_item_limit: parse_pos_u64(
                    env,
                    "NOTIFICATION_VERIFICATION_ADD_RATE_LIMIT_PER_CHANNEL_PER_WINDOW",
                    5,
                ),
                per_user_limit: parse_pos_u64(
                    env,
                    "NOTIFICATION_VERIFICATION_ADD_RATE_LIMIT_PER_USER_PER_WINDOW",
                    20,
                ),
                per_ip_limit: parse_pos_u64(
                    env,
                    "NOTIFICATION_VERIFICATION_ADD_RATE_LIMIT_PER_IP_PER_WINDOW",
                    150,
                ),
            },
        }
    }
}

/// Fail-open rate limiter for notification-channel verification routes (`notifverify:rl:`).
#[derive(Debug, Clone)]
pub struct VerificationCodeRateLimit {
    /// Redis/store key prefix (`"notifverify:rl:"`).
    pub key_prefix: &'static str,
    store: Arc<dyn RateLimitStore>,
    config: VerificationCodeRateLimitConfig,
}

impl VerificationCodeRateLimit {
    /// Exact key prefix matching `VerificationCodeRateLimit.ts`.
    pub const KEY_PREFIX: &'static str = "notifverify:rl:";

    /// Creates a new `VerificationCodeRateLimit`.
    pub fn new(store: Arc<dyn RateLimitStore>, config: VerificationCodeRateLimitConfig) -> Self {
        Self {
            key_prefix: Self::KEY_PREFIX,
            store,
            config,
        }
    }

    /// Normalizes a user ID key as `VerificationCodeRateLimit.resolveUserKey` does:
    /// `"anonymous"` with no user, and otherwise the id as a key segment, not trimmed.
    pub fn resolve_user_key(user_id: Option<&str>) -> String {
        match user_id {
            Some(id) => sanitize_key_segment(id, false),
            None => "anonymous".to_string(),
        }
    }

    /// Normalizes a channel row `itemId` (`<uuid>` lowercase, `"none"`, or `"invalid"`).
    pub fn resolve_item_key(item_id: Option<&str>) -> String {
        let Some(trimmed) = item_id.map(js_trim).filter(|s| !s.is_empty()) else {
            return "none".to_string();
        };
        if is_hyphenated_uuid(trimmed) {
            trimmed.to_ascii_lowercase()
        } else {
            "invalid".to_string()
        }
    }

    /// Formats the channel+project key for `Add` (`add{channel}:{project_or_none}`).
    pub fn resolve_channel_key(channel: &str, project_id: Option<&str>) -> String {
        let chan = sanitize_key_segment(&format!("add{}", js_trim(channel).to_lowercase()), false);
        let proj = match project_id.map(js_trim).filter(|s| !s.is_empty()) {
            Some(id) => sanitize_key_segment(&id.to_lowercase(), false),
            None => "none".to_string(),
        };
        format!("{chan}:{proj}")
    }

    /// Consumes one verification-code request across item, user, and IP/IPv6-`/64` counters.
    pub async fn consume(
        &self,
        bucket: VerificationCodeRateLimitBucket,
        item_key: &str,
        user_key: &str,
        client_ip: &str,
    ) -> RateLimitDecision<VerificationCodeRateLimitScope> {
        let cfg = match bucket {
            VerificationCodeRateLimitBucket::Verify => self.config.verify,
            VerificationCodeRateLimitBucket::Resend => self.config.resend,
            VerificationCodeRateLimitBucket::Add => self.config.add,
        };
        let now_ms = self.store.now_ms();
        let idx = window_index_for(now_ms, cfg.window_seconds);
        let ttl = cfg.window_seconds.saturating_mul(RATE_LIMIT_TTL_MULTIPLIER);
        let b = bucket.as_str();

        let fixed = [
            FixedCounterSpec {
                scope: VerificationCodeRateLimitScope::Item,
                key: format!("{}{b}:t:{user_key}:{item_key}:{idx}", self.key_prefix),
                limit: cfg.per_item_limit,
            },
            FixedCounterSpec {
                scope: VerificationCodeRateLimitScope::User,
                key: format!("{}{b}:u:{user_key}:{idx}", self.key_prefix),
                limit: cfg.per_user_limit,
            },
        ];

        let counters = [ClientCounterSpec {
            scope: VerificationCodeRateLimitScope::Ip,
            limit: cfg.per_ip_limit,
            ipv6_network_limit: None,
            key_prefix: format!("{}{b}:i:", self.key_prefix),
            window_index: idx,
        }];

        match count_client_request(self.store.as_ref(), client_ip, ttl, &fixed, &counters).await {
            Ok(None) => RateLimitDecision::Allowed,
            Ok(Some(refusal)) => RateLimitDecision::RateLimited {
                scope: refusal.scope,
                retry_after_seconds: seconds_until_window_end(now_ms, cfg.window_seconds),
                ipv6_network_64: refusal.ipv6_network_64,
                is_first_rejection_in_window: refusal.is_first_refusal_in_window,
            },
            Err(_) => RateLimitDecision::CounterUnavailable,
        }
    }

    /// Enforces the verification code limiter (fails open on store outage).
    pub async fn enforce(
        &self,
        bucket: VerificationCodeRateLimitBucket,
        item_key: &str,
        user_key: &str,
        client_ip: &str,
    ) -> Option<Response<Body>> {
        match self.consume(bucket, item_key, user_key, client_ip).await {
            RateLimitDecision::Allowed | RateLimitDecision::CounterUnavailable => None,
            RateLimitDecision::RateLimited {
                retry_after_seconds,
                ..
            } => Some(build_rate_limit_response(
                StatusCode::TOO_MANY_REQUESTS,
                bucket.refusal_message(),
                Some(retry_after_seconds),
            )),
        }
    }
}

// ============================================================================
// 9. WrongClusterKeyLimit (`cluster-key:wrong-keys:`, 15m, 10/IP, 100/IPv6 /64,
//    private IPs exempt, fail-open)
// ============================================================================

/// Refusal returned when a client has presented too many distinct wrong cluster keys.
pub type WrongClusterKeyRefusal = WrongKeyRefusal;

/// Counts distinct wrong cluster keys presented by non-private client addresses
/// (`cluster-key:wrong-keys:`, 15m window, 10/IP, 100/IPv6 `/64`, private IPs exempt, fail-open):
/// the cluster key's [`crate::wrong_key_limit::WrongKeyLimit`] (`WrongClusterKeyLimit.ts`).
#[derive(Debug, Clone)]
pub struct WrongClusterKeyLimit {
    /// Redis/store key prefix (`"cluster-key:wrong-keys:"`).
    pub key_prefix: &'static str,
    /// Fixed window seconds (`900`).
    pub window_seconds: u64,
    /// Distinct wrong keys permitted per client IP per window (`10`).
    pub per_address_limit: u64,
    /// How long the count may take before the key is compared without it, failing open
    /// (`WRONG_KEY_COUNT_TIMEOUT_MS`, 2 s).
    pub count_timeout: Duration,
    store: Arc<dyn RateLimitStore>,
    count_failed_logged_at_ms: Arc<AtomicU64>,
}

impl WrongClusterKeyLimit {
    /// Exact key prefix matching `WrongClusterKeyLimit.ts`.
    pub const KEY_PREFIX: &'static str = "cluster-key:wrong-keys:";
    /// Default window seconds (15 minutes).
    pub const DEFAULT_WINDOW_SECONDS: u64 = 15 * 60;
    /// Default distinct wrong keys per IP per window (`10`; IPv6 `/64` = `100`).
    pub const DEFAULT_PER_ADDRESS_LIMIT: u64 = 10;
    /// How long a count may take (`WRONG_KEY_COUNT_TIMEOUT_MS`).
    pub const DEFAULT_COUNT_TIMEOUT: Duration = WRONG_KEY_COUNT_TIMEOUT;
    /// Exact refusal message matching `WRONG_CLUSTER_KEYS_MESSAGE`.
    pub const REFUSAL_MESSAGE: &'static str = "This address has sent too many different wrong cluster keys, so its requests are refused for now. Wait for the time in the Retry-After header, then send the ONEUPTIME_SECRET the OneUptime app is set to.";

    /// Creates a new `WrongClusterKeyLimit` with OneUptime defaults.
    pub fn new(store: Arc<dyn RateLimitStore>) -> Self {
        Self {
            key_prefix: Self::KEY_PREFIX,
            window_seconds: Self::DEFAULT_WINDOW_SECONDS,
            per_address_limit: Self::DEFAULT_PER_ADDRESS_LIMIT,
            count_timeout: Self::DEFAULT_COUNT_TIMEOUT,
            store,
            count_failed_logged_at_ms: Arc::new(AtomicU64::new(0)),
        }
    }

    /// The limit's words and sets (`WrongClusterKeyLimit.ts`'s `LIMIT`).
    pub fn spec(&self) -> WrongKeyLimitSpec {
        WrongKeyLimitSpec {
            scope: "wrong cluster key",
            log_source: "ClusterKeyAuthorization",
            counted_keys: "different wrong cluster keys",
            key_prefix: self.key_prefix,
            per_address: self.per_address_limit,
            window_seconds: self.window_seconds,
            count_failed_message: "WrongClusterKeyLimit: the wrong cluster key count failed, so cluster keys are compared without it",
        }
    }

    /// Checks whether `client_ip` is over the distinct wrong-key limit, recording
    /// `wrong_key_digest` when `Some(...)` (never recorded for the right key `None`).
    ///
    /// - Private network addresses are exempt and always return `None`.
    /// - Store failures, and a count that takes longer than `count_timeout`, fail open
    ///   and return `None`, as `WrongKeyLimit.check` does.
    pub async fn check(
        &self,
        client_ip: &str,
        wrong_key_digest: Option<&str>,
    ) -> Option<WrongClusterKeyRefusal> {
        count_different_wrong_keys(
            self.store.as_ref(),
            &self.spec(),
            self.count_timeout,
            &self.count_failed_logged_at_ms,
            client_ip,
            wrong_key_digest,
            None,
        )
        .await
        .refusal()
    }
}

/// Composable Axum middleware helper applying `McpOAuthRateLimit` to an Axum route.
pub async fn mcp_oauth_rate_limit_middleware(
    limiter: Arc<McpOAuthRateLimit>,
    bucket: McpOAuthRateLimitBucket,
    ip_resolver: ClientIpResolver,
    req: Request<Body>,
    next: Next,
) -> Response<Body> {
    let client_ip = ip_resolver
        .resolve_from_request(&req)
        .unwrap_or_else(|| "unknown".to_string());
    let cred = if matches!(bucket, McpOAuthRateLimitBucket::McpRequest) {
        McpOAuthRateLimit::resolve_credential_key(req.headers())
    } else {
        None
    };

    if let Some(rejection) = limiter.enforce(bucket, &client_ip, cred.as_deref()).await {
        return rejection;
    }

    next.run(req).await
}
