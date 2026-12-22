//! Dual-backend fixed-window rate limiter (`InMemoryRateLimitStore` default +
//! HA `CacheRateLimitStore` backed by `ou-cache`), dual-tier IPv4 + IPv6 `/64`
//! accounting, all 8 dedicated OneUptime rate limiters, and `WrongClusterKeyLimit`.

use crate::client_ip::{get_ipv6_network_rate_limit, RateLimitClient};
use crate::node_env::parse_int;
use crate::valkey_counters;
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, HeaderValue, Response, StatusCode};
use axum::response::IntoResponse;
use axum::Json;
use ou_cache::{CacheBackend, CacheError, DistributedLock};
use ou_config::EnvSource;
use ou_runtime::app_metrics::access::{
    count_rate_limit_refusal, count_rate_limit_unavailable, RateLimitGranularity,
};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::Digest as _;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use thiserror::Error;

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

mod auth_limiters;
mod feed_and_notification_limiters;

pub use auth_limiters::{
    FormRateLimit, FormRateLimitBucket, FormRateLimitConfig, FormRateLimitScope,
    IdentityBucketConfig, IdentityRateLimit, IdentityRateLimitBucket, IdentityRateLimitConfig,
    IdentityRateLimitScope, McpOAuthRateLimit, McpOAuthRateLimitBucket, McpOAuthRateLimitConfig,
};
pub use feed_and_notification_limiters::{
    mcp_oauth_rate_limit_middleware, resolve_subscriber_notification_user_key,
    OnCallCalendarFeedRateLimit, OnCallCalendarFeedRateLimitConfig,
    OnCallCalendarFeedRateLimitScope, PublicDashboardRateLimit, PublicDashboardRateLimitBucket,
    PublicDashboardRateLimitConfig, PublicDashboardRateLimitScope, SecurityBlocklistFeedRateLimit,
    SecurityBlocklistFeedRateLimitScope, SubscriberNotificationPreviewRateLimit,
    SubscriberNotificationRateLimitScope, SubscriberNotificationTestSendRateLimit,
    VerificationBucketConfig, VerificationCodeRateLimit, VerificationCodeRateLimitBucket,
    VerificationCodeRateLimitConfig, VerificationCodeRateLimitScope, WrongClusterKeyLimit,
    WrongClusterKeyRefusal, SECURITY_BLOCKLIST_FEED_RATE_LIMITED_MESSAGE,
};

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
