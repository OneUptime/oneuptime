//! In-process Moka cache, local lease lock, and broadcast pub/sub backend.

use super::*;
use async_trait::async_trait;
use failed_sign_ins::FailedSignInsCounted;
use fred::prelude::*;
use moka::future::Cache;
use moka::notification::RemovalCause;
use moka::ops::compute::{CompResult, Op};
use ou_runtime::app_metrics::cache::{
    count_cache_eviction, count_cache_lookups, CacheOutcome, CacheTier, EvictionReason,
};
use ou_runtime::app_metrics::database::{self as db_metrics, DbPoolRole, DbSystem};
use paced_attempts::AttemptsInARow;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;
use uuid::Uuid;

// ============================================================================
// Single-Node Default: In-Process `moka` + Tokio Broadcast (Zero Valkey)
// ============================================================================

#[derive(Debug, Clone)]
pub(crate) struct TimedEntry {
    pub(crate) value: String,
    pub(crate) expires_at: Instant,
}

const LOCK_PRUNE_MIN_THRESHOLD: usize = 64;

#[derive(Debug, Clone)]
pub(crate) struct LocalLockEntry {
    pub(crate) token: String,
    pub(crate) expires_at: Instant,
}

#[derive(Debug)]
pub(crate) struct LocalLockTable {
    pub(crate) entries: HashMap<String, LocalLockEntry>,
    pub(crate) next_prune_at: usize,
}

impl LocalLockTable {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            next_prune_at: LOCK_PRUNE_MIN_THRESHOLD,
        }
    }

    fn maybe_prune(&mut self, now: Instant) {
        if self.entries.len() < self.next_prune_at {
            return;
        }
        self.entries.retain(|_, entry| now < entry.expires_at);
        let live = self.entries.len();
        self.next_prune_at = live.saturating_mul(2).max(LOCK_PRUNE_MIN_THRESHOLD);
        let target_cap = live.saturating_mul(4).max(LOCK_PRUNE_MIN_THRESHOLD);
        if self.entries.capacity() > target_cap {
            self.entries.shrink_to(target_cap);
        }
    }
}

fn prune_empty_channel(
    channels: &Mutex<HashMap<String, broadcast::Sender<String>>>,
    channel: &str,
) {
    let mut guard = channels.lock();
    if guard
        .get(channel)
        .is_some_and(|sender| sender.receiver_count() == 0)
    {
        guard.remove(channel);
        let target_cap = guard.len().saturating_mul(4).max(64);
        if guard.capacity() > target_cap {
            guard.shrink_to(target_cap);
        }
    }
}

/// Single-node in-process cache, lock manager, and broadcast pub/sub backend.
#[derive(Clone)]
pub struct LocalCacheBackend {
    pub(crate) cache: Cache<String, TimedEntry>,
    pub(crate) locks: Arc<Mutex<LocalLockTable>>,
    pub(crate) channels: Arc<Mutex<HashMap<String, broadcast::Sender<String>>>>,
}

impl std::fmt::Debug for LocalCacheBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalCacheBackend")
            .field("entry_count", &self.cache.entry_count())
            .finish()
    }
}

/// Records a `moka` cache eviction in `oneuptime.cache.eviction.count` when `cause` is a
/// real eviction (`Size` -> `capacity`, `Expired` -> `ttl`), ignoring explicit invalidations
/// and replacements (matching Node's `InMemoryTTLCache` and `InMemoryLruCache`).
pub fn record_moka_eviction(tier: CacheTier, cause: RemovalCause) {
    match cause {
        RemovalCause::Size => count_cache_eviction(tier, EvictionReason::Capacity, 1),
        RemovalCause::Expired => count_cache_eviction(tier, EvictionReason::Ttl, 1),
        RemovalCause::Explicit | RemovalCause::Replaced => {}
    }
}

/// Extracts a Redis error prefix like `WRONGTYPE`, `ERR`, or `LOADING` (matching Node's
/// `DatabaseClientSpan.redisErrorPrefix`), falling back to the `fred` error kind name.
pub(crate) fn describe_redis_error(err: &fred::error::Error) -> String {
    let details = err.details();
    let prefix_len = details
        .bytes()
        .take(33)
        .take_while(|b| b.is_ascii_uppercase())
        .count();
    if (2..=32).contains(&prefix_len)
        && (prefix_len == details.len() || details.as_bytes().get(prefix_len) == Some(&b' '))
    {
        return details[..prefix_len].to_string();
    }
    format!("{:?}", err.kind())
}

pub(crate) fn record_redis_op<T>(
    operation: &str,
    duration: Duration,
    result: &Result<T, fred::error::Error>,
) {
    db_metrics::record_operation(
        DbSystem::Redis,
        operation,
        DbPoolRole::Default,
        result.is_ok(),
        duration,
    );
    if let Err(err) = result {
        let err_type = describe_redis_error(err);
        db_metrics::record_error(DbSystem::Redis, operation, DbPoolRole::Default, &err_type);
        if matches!(err.kind(), ErrorKind::Timeout) {
            db_metrics::record_timeout(DbSystem::Redis, "command_timeout");
        }
    }
}

impl LocalCacheBackend {
    /// Creates a new in-process backend with `max_capacity` entries.
    pub fn new(max_capacity: u64) -> Self {
        Self {
            cache: Cache::builder()
                .max_capacity(max_capacity)
                .eviction_listener(|_key, _value, cause| {
                    record_moka_eviction(CacheTier::MemoryTtl, cause);
                })
                .build(),
            locks: Arc::new(Mutex::new(LocalLockTable::new())),
            channels: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Runs pending `moka` maintenance tasks (such as capacity eviction callbacks) immediately.
    pub async fn run_pending_tasks(&self) {
        self.cache.run_pending_tasks().await;
    }

    /// Whether the lock `key` is held here now.
    pub(crate) fn is_locked(&self, key: &str) -> bool {
        self.locks
            .lock()
            .entries
            .get(key)
            .is_some_and(|held| Instant::now() < held.expires_at)
    }
}

#[async_trait]
impl CacheBackend for LocalCacheBackend {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        let Some(entry) = self.cache.get(key).await else {
            count_cache_lookups(CacheTier::MemoryTtl, CacheOutcome::Miss, 1);
            return Ok(None);
        };
        if Instant::now() < entry.expires_at {
            count_cache_lookups(CacheTier::MemoryTtl, CacheOutcome::Hit, 1);
            return Ok(Some(entry.value));
        }
        // Re-check under moka's per-key lock so an expired read can never
        // evict a fresher value written concurrently after the fast-path read.
        let result = self
            .cache
            .entry_by_ref(key)
            .and_compute_with(|held| {
                let now = Instant::now();
                let op = match held {
                    Some(existing) if now >= existing.value().expires_at => Op::Remove,
                    _ => Op::Nop,
                };
                std::future::ready(op)
            })
            .await;
        match result {
            CompResult::Removed(_) => {
                count_cache_eviction(CacheTier::MemoryTtl, EvictionReason::Ttl, 1);
                count_cache_lookups(CacheTier::MemoryTtl, CacheOutcome::Miss, 1);
                Ok(None)
            }
            CompResult::Unchanged(fresh) => {
                count_cache_lookups(CacheTier::MemoryTtl, CacheOutcome::Hit, 1);
                Ok(Some(fresh.into_value().value))
            }
            CompResult::StillNone(_) | CompResult::Inserted(_) | CompResult::ReplacedWith(_) => {
                count_cache_lookups(CacheTier::MemoryTtl, CacheOutcome::Miss, 1);
                Ok(None)
            }
        }
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
        let entry = TimedEntry {
            value,
            expires_at: Instant::now() + ttl,
        };
        self.cache.insert(key.to_string(), entry).await;
        Ok(())
    }

    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        self.cache.invalidate(key).await;
        Ok(())
    }
}

/// Each runs under moka's lock on its key, so the ones on one key run one at a
/// time.
#[async_trait]
impl AtomicCacheBackend for LocalCacheBackend {
    async fn set_if_absent(
        &self,
        key: &str,
        value: String,
        ttl: Duration,
    ) -> Result<bool, CacheError> {
        let now = Instant::now();
        let stored = self
            .cache
            .entry_by_ref(key)
            .and_compute_with(|held| {
                let is_held = held.is_some_and(|held| now < held.value().expires_at);
                let entry = TimedEntry {
                    value,
                    expires_at: now + ttl,
                };
                std::future::ready(if is_held { Op::Nop } else { Op::Put(entry) })
            })
            .await;
        Ok(matches!(
            stored,
            CompResult::Inserted(_) | CompResult::ReplacedWith(_)
        ))
    }

    async fn take(&self, key: &str) -> Result<Option<String>, CacheError> {
        let taken = self
            .cache
            .entry_by_ref(key)
            .and_compute_with(|_| std::future::ready(Op::Remove))
            .await;
        let CompResult::Removed(taken) = taken else {
            return Ok(None);
        };
        let taken = taken.into_value();
        Ok((Instant::now() < taken.expires_at).then_some(taken.value))
    }

    async fn delete_if_value(&self, key: &str, expected: &str) -> Result<bool, CacheError> {
        let now = Instant::now();
        let deleted = self
            .cache
            .entry_by_ref(key)
            .and_compute_with(|held| {
                let is_held = held.is_some_and(|held| {
                    let held = held.value();
                    now < held.expires_at && held.value == expected
                });
                std::future::ready(if is_held { Op::Remove } else { Op::Nop })
            })
            .await;
        Ok(matches!(deleted, CompResult::Removed(_)))
    }

    async fn increment_by_with_expiry(
        &self,
        key: &str,
        delta: u64,
        ttl: Duration,
    ) -> Result<u64, CacheError> {
        let delta_i64 = i64::try_from(delta).map_err(|_| {
            CacheError::Backend("ERR value is not an integer or out of range".to_string())
        })?;
        let now = Instant::now();
        let updated = self
            .cache
            .entry_by_ref(key)
            .and_try_compute_with(|held| async move {
                match held {
                    Some(held) if now < held.value().expires_at => {
                        let current = held.value().value.trim().parse::<i64>().map_err(|_| {
                            CacheError::Backend(
                                "ERR value is not an integer or out of range".to_string(),
                            )
                        })?;
                        let next = current.checked_add(delta_i64).ok_or_else(|| {
                            CacheError::Backend(
                                "ERR value is not an integer or out of range".to_string(),
                            )
                        })?;
                        // Fixed window: keep the first increment's expiry unchanged.
                        Ok::<_, CacheError>(Op::Put(TimedEntry {
                            value: next.to_string(),
                            expires_at: held.value().expires_at,
                        }))
                    }
                    _ => Ok(Op::Put(TimedEntry {
                        value: delta_i64.to_string(),
                        expires_at: now + ttl,
                    })),
                }
            })
            .await?;
        let value = match updated {
            CompResult::Inserted(entry) | CompResult::ReplacedWith(entry) => {
                entry.into_value().value
            }
            _ => {
                return Err(CacheError::Backend(
                    "counter entry was not updated".to_string(),
                ));
            }
        };
        let parsed = value.parse::<i64>().map_err(|_| {
            CacheError::Backend("ERR value is not an integer or out of range".to_string())
        })?;
        Ok(u64::try_from(parsed).unwrap_or(0))
    }

    async fn increment_if_below(
        &self,
        key: &str,
        limit: u64,
        ttl: Duration,
    ) -> Result<Option<u64>, CacheError> {
        let not_an_integer =
            || CacheError::Backend("ERR value is not an integer or out of range".to_string());
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let now = Instant::now();
        let updated = self
            .cache
            .entry_by_ref(key)
            .and_try_compute_with(|held| async move {
                let live = held.filter(|held| now < held.value().expires_at);
                let current = match &live {
                    Some(held) => held
                        .value()
                        .value
                        .trim()
                        .parse::<i64>()
                        .map_err(|_| not_an_integer())?,
                    None => 0,
                };
                if current >= limit {
                    return Ok::<_, CacheError>(Op::Nop);
                }
                let count = current.checked_add(1).ok_or_else(not_an_integer)?;
                // The window starts with the first increment and never moves after it.
                let expires_at = match &live {
                    Some(held) if count != 1 => held.value().expires_at,
                    _ => now + ttl,
                };
                Ok(Op::Put(TimedEntry {
                    value: count.to_string(),
                    expires_at,
                }))
            })
            .await?;
        match updated {
            CompResult::Inserted(entry) | CompResult::ReplacedWith(entry) => {
                let count = entry
                    .into_value()
                    .value
                    .parse::<i64>()
                    .map_err(|_| not_an_integer())?;
                Ok(Some(u64::try_from(count).unwrap_or(0)))
            }
            _ => Ok(None),
        }
    }

    async fn increment_if_exists(&self, key: &str) -> Result<Option<u64>, CacheError> {
        let not_an_integer =
            || CacheError::Backend("ERR value is not an integer or out of range".to_string());
        let now = Instant::now();
        let updated = self
            .cache
            .entry_by_ref(key)
            .and_try_compute_with(|held| async move {
                let Some(live) = held.filter(|held| now < held.value().expires_at) else {
                    return Ok::<_, CacheError>(Op::Nop);
                };
                let current = live
                    .value()
                    .value
                    .trim()
                    .parse::<i64>()
                    .map_err(|_| not_an_integer())?;
                let next = current.checked_add(1).ok_or_else(not_an_integer)?;
                Ok(Op::Put(TimedEntry {
                    value: next.to_string(),
                    expires_at: live.value().expires_at,
                }))
            })
            .await?;
        match updated {
            CompResult::ReplacedWith(entry) => {
                let count = entry
                    .into_value()
                    .value
                    .parse::<i64>()
                    .map_err(|_| not_an_integer())?;
                Ok(Some(u64::try_from(count).unwrap_or(0)))
            }
            _ => Ok(None),
        }
    }

    async fn set_if_changed(
        &self,
        key: &str,
        value: String,
        ttl: Duration,
    ) -> Result<bool, CacheError> {
        let now = Instant::now();
        let updated = self
            .cache
            .entry_by_ref(key)
            .and_compute_with(|held| async move {
                if let Some(live) = held.filter(|held| now < held.value().expires_at) {
                    if live.value().value == value {
                        return Op::Nop;
                    }
                }
                Op::Put(TimedEntry {
                    value,
                    expires_at: now + ttl,
                })
            })
            .await;
        Ok(matches!(
            updated,
            CompResult::Inserted(_) | CompResult::ReplacedWith(_)
        ))
    }

    async fn start_paced_attempt(
        &self,
        key: &str,
        now_ms: i64,
        pace: &AttemptPace,
    ) -> Result<PacedAttempt, CacheError> {
        let now = Instant::now();
        let mut decided = None;
        self.cache
            .entry_by_ref(key)
            .and_try_compute_with(|held| {
                let held = held.filter(|held| now < held.value().expires_at);
                let counted = match &held {
                    None => Ok(AttemptsInARow::default()),
                    Some(held) => {
                        AttemptsInARow::from_value(&held.value().value).ok_or_else(|| {
                            CacheError::Backend("the attempts in a row cannot be read".to_string())
                        })
                    }
                };
                std::future::ready(counted.map(|counted| {
                    let (after, attempt) = counted.attempt(now_ms, pace);
                    decided = Some(attempt);
                    match attempt {
                        PacedAttempt::Waiting { .. } => Op::Nop,
                        PacedAttempt::Allowed { .. } => Op::Put(TimedEntry {
                            value: after.to_value(),
                            expires_at: now + pace.forgotten_after,
                        }),
                    }
                }))
            })
            .await?;
        decided.ok_or_else(|| CacheError::Backend("the attempt was not counted".to_string()))
    }

    async fn count_failed_sign_in(
        &self,
        key: &str,
        now_ms: i64,
        bound: &FailedSignInBound,
    ) -> Result<FailedSignInCount, CacheError> {
        let now = Instant::now();
        let mut decided = None;
        self.cache
            .entry_by_ref(key)
            .and_try_compute_with(|held| {
                let held = held.filter(|held| now < held.value().expires_at);
                let counted = match &held {
                    None => Ok(FailedSignInsCounted::default()),
                    Some(held) => {
                        FailedSignInsCounted::from_value(&held.value().value).ok_or_else(|| {
                            CacheError::Backend("the failed sign-ins cannot be read".to_string())
                        })
                    }
                };
                std::future::ready(counted.map(|counted| {
                    let (after, count) = counted.attempt(now_ms, bound);
                    decided = Some(count);
                    Op::Put(TimedEntry {
                        value: after.to_value(),
                        expires_at: now + bound.kept_for,
                    })
                }))
            })
            .await?;
        decided.ok_or_else(|| CacheError::Backend("the failed sign-in was not counted".to_string()))
    }
}

#[async_trait]
impl DistributedLock for LocalCacheBackend {
    async fn acquire(&self, key: &str, ttl: Duration) -> Result<Option<LockLease>, CacheError> {
        let mut guard = self.locks.lock();
        let now = Instant::now();
        guard.maybe_prune(now);
        if let Some(existing) = guard.entries.get(key) {
            if now < existing.expires_at {
                return Ok(None);
            }
        }
        let token = Uuid::new_v4().to_string();
        guard.entries.insert(
            key.to_string(),
            LocalLockEntry {
                token: token.clone(),
                expires_at: now + ttl,
            },
        );
        Ok(Some(LockLease {
            key: key.to_string(),
            token,
        }))
    }

    async fn release(&self, lease: &LockLease) -> Result<bool, CacheError> {
        let mut guard = self.locks.lock();
        let now = Instant::now();
        guard.maybe_prune(now);
        if let Some(existing) = guard.entries.get(&lease.key) {
            if now >= existing.expires_at {
                guard.entries.remove(&lease.key);
                return Ok(false);
            }
            if existing.token == lease.token {
                guard.entries.remove(&lease.key);
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn extend(&self, lease: &LockLease, ttl: Duration) -> Result<bool, CacheError> {
        let mut guard = self.locks.lock();
        let now = Instant::now();
        guard.maybe_prune(now);
        if let Some(existing) = guard.entries.get_mut(&lease.key) {
            if now >= existing.expires_at {
                guard.entries.remove(&lease.key);
                return Ok(false);
            }
            if existing.token == lease.token {
                existing.expires_at = now + ttl;
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn supports_extend(&self) -> bool {
        true
    }
}

#[async_trait]
impl PubSubBackend for LocalCacheBackend {
    async fn publish(&self, channel: &str, payload: String) -> Result<(), CacheError> {
        self.publish_counted(channel, payload).await.map(|_| ())
    }

    async fn publish_counted(
        &self,
        channel: &str,
        payload: String,
    ) -> Result<Option<u64>, CacheError> {
        let sender = {
            let mut guard = self.channels.lock();
            match guard.get(channel) {
                Some(sender) if sender.receiver_count() > 0 => Some(sender.clone()),
                Some(_) => {
                    guard.remove(channel);
                    None
                }
                None => None,
            }
        };
        let Some(sender) = sender else {
            return Ok(Some(0));
        };
        // Sent to nobody when the last subscriber raced out.
        let reached = sender.send(payload).unwrap_or(0);
        if reached == 0 {
            prune_empty_channel(&self.channels, channel);
        }
        Ok(Some(u64::try_from(reached).unwrap_or(u64::MAX)))
    }

    async fn subscribe(
        &self,
        channel: &str,
    ) -> Result<tokio::sync::mpsc::Receiver<String>, CacheError> {
        let mut rx = {
            let mut guard = self.channels.lock();
            guard
                .entry(channel.to_string())
                .or_insert_with(|| broadcast::channel(256).0)
                .subscribe()
        };
        let channels_weak: Weak<Mutex<HashMap<String, broadcast::Sender<String>>>> =
            Arc::downgrade(&self.channels);
        let channel_name = channel.to_string();
        let (tx, mpsc_rx) = tokio::sync::mpsc::channel(256);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    () = tx.closed() => break,
                    received = rx.recv() => {
                        match received {
                            Ok(msg) => {
                                if tx.send(msg).await.is_err() {
                                    break;
                                }
                            }
                            Err(broadcast::error::RecvError::Lagged(_)) => {}
                            Err(broadcast::error::RecvError::Closed) => break,
                        }
                    }
                }
            }
            drop(rx);
            if let Some(channels) = channels_weak.upgrade() {
                prune_empty_channel(&channels, &channel_name);
            }
        });
        Ok(mpsc_rx)
    }

    async fn subscribe_events(
        &self,
        channel: &str,
    ) -> Result<tokio::sync::mpsc::Receiver<PubSubEvent>, CacheError> {
        let mut rx = {
            let mut guard = self.channels.lock();
            guard
                .entry(channel.to_string())
                .or_insert_with(|| broadcast::channel(256).0)
                .subscribe()
        };
        let channels_weak: Weak<Mutex<HashMap<String, broadcast::Sender<String>>>> =
            Arc::downgrade(&self.channels);
        let channel_name = channel.to_string();
        let (tx, mpsc_rx) = tokio::sync::mpsc::channel(256);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    () = tx.closed() => break,
                    received = rx.recv() => {
                        match received {
                            Ok(msg) => {
                                if tx.send(PubSubEvent::Message(msg)).await.is_err() {
                                    break;
                                }
                            }
                            Err(broadcast::error::RecvError::Lagged(_)) => {
                                if tx.send(PubSubEvent::ResyncRequired).await.is_err() {
                                    break;
                                }
                            }
                            Err(broadcast::error::RecvError::Closed) => break,
                        }
                    }
                }
            }
            drop(rx);
            if let Some(channels) = channels_weak.upgrade() {
                prune_empty_channel(&channels, &channel_name);
            }
        });
        Ok(mpsc_rx)
    }
}
