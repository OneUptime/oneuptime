//! The metrics of the page's Valkey, caches and locks table, as AppMetrics.ts defines them:
//! the connection to Valkey, the lookups of the caches, and the locks and permits shared
//! through it.

use super::{counter, gauge, histogram, Metric, SEMAPHORE_ACQUIRE_DURATION_BUCKETS_IN_MS};

pub static REDIS_RECONNECT_COUNT: Metric = counter(
    "oneuptime.redis.reconnect.count",
    "1",
    &["redis.client"],
    "Number of Valkey/Redis reconnect attempts, partitioned by client role (primary, bullmq, bullmq-fail-fast or job-data).",
);
pub static REDIS_CONNECTED: Metric = gauge(
    "oneuptime.redis.connected",
    "1",
    &["redis.client"],
    "Whether the Valkey/Redis client is in the ready state (1 = connected, 0 = disconnected), partitioned by client role.",
);
pub static CACHE_REQUEST_COUNT: Metric = counter(
    "oneuptime.cache.request.count",
    "1",
    &["cache.tier", "outcome"],
    "Number of cache lookups, partitioned by tier (redis, memory_ttl, memory_lru) and outcome (hit, miss, error).",
);
pub static CACHE_EVICTION_COUNT: Metric = counter(
    "oneuptime.cache.eviction.count",
    "1",
    &["cache.tier", "reason"],
    "Number of in-memory cache evictions or rejections, partitioned by tier and reason (capacity, ttl, oversized).",
);
pub static CACHE_RULE_SET_GENERATION_COUNT: Metric = counter(
    "oneuptime.cache.rule_set.generation.count",
    "1",
    &["scope", "cause"],
    "Number of new generations of the projects' kept rules, partitioned by scope (project, every_project) and cause (rule, named_record_deleted, named_record_written, unknown). An every_project generation makes every process read every project's rules again.",
);
pub static SEMAPHORE_ACQUIRE_COUNT: Metric = counter(
    "oneuptime.semaphore.acquire.count",
    "1",
    &["semaphore.kind", "semaphore.namespace", "outcome"],
    "Number of distributed Redis lock/permit acquisition attempts, partitioned by kind, namespace, and outcome.",
);
pub static SEMAPHORE_ACQUIRE_DURATION: Metric = histogram(
    "oneuptime.semaphore.acquire.duration",
    "ms",
    &["semaphore.kind", "semaphore.namespace", "outcome"],
    SEMAPHORE_ACQUIRE_DURATION_BUCKETS_IN_MS,
    "Duration of distributed Redis lock/permit acquisitions, partitioned by kind, namespace, and outcome.",
);
pub static SEMAPHORE_LOCK_LOST_COUNT: Metric = counter(
    "oneuptime.semaphore.lock_lost.count",
    "1",
    &["semaphore.kind", "semaphore.namespace"],
    "Number of held distributed locks or permits lost before release, partitioned by kind and namespace.",
);

/// Every metric of the page's Valkey, caches and locks table, in its order.
pub static ALL: [&Metric; 8] = [
    &REDIS_RECONNECT_COUNT,
    &REDIS_CONNECTED,
    &CACHE_REQUEST_COUNT,
    &CACHE_EVICTION_COUNT,
    &CACHE_RULE_SET_GENERATION_COUNT,
    &SEMAPHORE_ACQUIRE_COUNT,
    &SEMAPHORE_ACQUIRE_DURATION,
    &SEMAPHORE_LOCK_LOST_COUNT,
];

/// Those this release does not record yet: none.
pub static NOT_RECORDED: [&Metric; 0] = [];

/// Those a Rust server has nothing to record of: it keeps no project's rules between the
/// incidents and alerts it creates, reading them each time, so no generation of them starts.
pub static NO_COUNTERPART: [&Metric; 1] = [&CACHE_RULE_SET_GENERATION_COUNT];

/// Counts a reconnection of the Valkey client `client` (`redis.client`: `primary`).
pub fn count_valkey_reconnect(client: &str) {
    REDIS_RECONNECT_COUNT.add(1.0, &[("redis.client", client)]);
}

/// Reads whether the Valkey client `client` is connected with `is_connected`, `1` or `0`,
/// each time the metrics are sent (`registerRedisConnectionGauge`). A later reader takes the
/// place of an earlier one.
pub fn observe_valkey_connection(
    client: &'static str,
    is_connected: impl Fn() -> bool + Send + Sync + 'static,
) {
    REDIS_CONNECTED.observe(move || {
        let connected = if is_connected() { 1.0 } else { 0.0 };
        vec![(
            connected,
            vec![("redis.client".to_string(), client.to_string())],
        )]
    });
}

/// What a lookup of a cache found (`outcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheOutcome {
    /// The value was there.
    Hit,
    /// It was not.
    Miss,
    /// The cache could not be asked.
    Error,
}

impl CacheOutcome {
    /// The outcome as Node counts it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hit => "hit",
            Self::Miss => "miss",
            Self::Error => "error",
        }
    }
}

/// Which cache tier answered a lookup or evicted an entry (`cache.tier`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheTier {
    /// Shared Valkey / Redis cache (`redis`).
    Redis,
    /// In-memory TTL cache (`memory_ttl`).
    MemoryTtl,
    /// In-memory LRU / byte-bounded cache (`memory_lru`).
    MemoryLru,
}

impl CacheTier {
    /// Exact `cache.tier` label matching Node's `GlobalCache`, `InMemoryTTLCache`, and
    /// `InMemoryLruCache`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Redis => "redis",
            Self::MemoryTtl => "memory_ttl",
            Self::MemoryLru => "memory_lru",
        }
    }
}

/// Why an in-memory cache dropped or refused an entry (`reason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvictionReason {
    /// Evicted to stay within max entries or max bytes (`capacity`).
    Capacity,
    /// Expired past its time-to-live (`ttl`).
    Ttl,
    /// Refused on write because the entry exceeded the cache's size limit (`oversized`).
    Oversized,
}

impl EvictionReason {
    /// Exact `reason` label matching Node's `InMemoryTTLCache` and `InMemoryLruCache`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Capacity => "capacity",
            Self::Ttl => "ttl",
            Self::Oversized => "oversized",
        }
    }
}

/// Counts `count` lookups of `tier` that ended with `outcome` (`oneuptime.cache.request.count`).
pub fn count_cache_lookups(tier: CacheTier, outcome: CacheOutcome, count: u64) {
    if count == 0 {
        return;
    }
    CACHE_REQUEST_COUNT.add(
        count as f64,
        &[("cache.tier", tier.as_str()), ("outcome", outcome.as_str())],
    );
}

/// Counts `count` lookups of the cache every server shares, Valkey (`cache.tier`: `redis`),
/// that found `outcome` (`GlobalCache.recordCacheMetric`).
pub fn count_shared_cache_lookups(outcome: CacheOutcome, count: u64) {
    count_cache_lookups(CacheTier::Redis, outcome, count);
}

/// Counts `count` entries dropped or refused by an in-memory cache of `tier` for `reason`
/// (`oneuptime.cache.eviction.count`).
pub fn count_cache_eviction(tier: CacheTier, reason: EvictionReason, count: u64) {
    if count == 0 {
        return;
    }
    CACHE_EVICTION_COUNT.add(
        count as f64,
        &[("cache.tier", tier.as_str()), ("reason", reason.as_str())],
    );
}

/// What was taken: a lock, held by one at a time, or a permit of a pool (`semaphore.kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SemaphoreKind {
    /// A lock (`Semaphore.lock`).
    Lock,
    /// A permit (`Semaphore.acquirePermit`).
    Permit,
}

impl SemaphoreKind {
    /// The kind as Node counts it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lock => "lock",
            Self::Permit => "permit",
        }
    }
}

/// How an attempt to take a lock or a permit ended (`outcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SemaphoreOutcome {
    /// It was taken.
    Acquired,
    /// Someone else held it for as long as it was tried for.
    Timeout,
    /// Valkey could not be asked.
    Error,
}

impl SemaphoreOutcome {
    /// The outcome as Node counts it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Acquired => "acquired",
            Self::Timeout => "timeout",
            Self::Error => "error",
        }
    }
}

/// The namespace a lock or a permit is counted under (`boundedSemaphoreNamespace`): `dynamic`
/// for one that is empty or holds an id, so the series stay few, else cut to 64 characters.
pub fn semaphore_namespace(namespace: &str) -> String {
    if namespace.is_empty() || holds_uuid(namespace) {
        return "dynamic".to_string();
    }
    namespace.chars().take(64).collect()
}

/// Whether `text` holds a UUID anywhere, in either case (Node's `UUID_PATTERN`).
fn holds_uuid(text: &str) -> bool {
    const GROUPS: [usize; 5] = [8, 4, 4, 4, 12];
    let bytes = text.as_bytes();
    (0..bytes.len()).any(|start| {
        let mut at = start;
        GROUPS.iter().enumerate().all(|(group, &length)| {
            if group > 0 {
                if bytes.get(at) != Some(&b'-') {
                    return false;
                }
                at += 1;
            }
            let hex = bytes
                .get(at..at + length)
                .is_some_and(|digits| digits.iter().all(u8::is_ascii_hexdigit));
            at += length;
            hex
        })
    })
}

/// Counts one attempt to take a lock or a permit of `namespace`, and how long it took
/// (`recordSemaphoreAcquire`).
pub fn record_semaphore_acquire(
    kind: SemaphoreKind,
    namespace: &str,
    outcome: SemaphoreOutcome,
    duration_ms: f64,
) {
    let namespace = semaphore_namespace(namespace);
    let attributes = [
        ("semaphore.kind", kind.as_str()),
        ("semaphore.namespace", namespace.as_str()),
        ("outcome", outcome.as_str()),
    ];
    SEMAPHORE_ACQUIRE_COUNT.add(1.0, &attributes);
    SEMAPHORE_ACQUIRE_DURATION.record(duration_ms.max(0.0), &attributes);
}

/// Counts a lock or a permit of `namespace` lost before it was given back
/// (`recordSemaphoreLockLost`).
pub fn count_semaphore_lock_lost(kind: SemaphoreKind, namespace: &str) {
    let namespace = semaphore_namespace(namespace);
    SEMAPHORE_LOCK_LOST_COUNT.add(
        1.0,
        &[
            ("semaphore.kind", kind.as_str()),
            ("semaphore.namespace", namespace.as_str()),
        ],
    );
}
