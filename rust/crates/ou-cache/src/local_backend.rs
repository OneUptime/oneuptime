//! In-process Moka cache, local lease lock, and broadcast pub/sub backend.
//!
//! Beside texts it holds the structures of [`own_keys`](crate::own_keys), which scripts change.

use super::*;
use async_trait::async_trait;
use copies::Copied;
use failed_sign_ins::FailedSignInsCounted;
use fred::prelude::*;
use moka::notification::RemovalCause;
use moka::ops::compute::{CompResult, Op};
use moka::policy::EvictionPolicy;
use moka::sync::Cache;
use moka::{Entry, Expiry};
use ou_runtime::app_metrics::cache::{
    count_cache_eviction, count_cache_lookups, CacheOutcome, CacheTier, EvictionReason,
};
use ou_runtime::app_metrics::database::{self as db_metrics, DbPoolRole, DbSystem};
use ou_runtime::own_telemetry::{calls_are_traced, CallSpan, DatabaseCall, DatabaseServer};
use own_keys::{not_an_integer, Held, OwnKeys};
use paced_attempts::AttemptsInARow;
use parking_lot::{Mutex, RwLock};
use std::collections::HashMap;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;
use uuid::Uuid;

// ============================================================================
// Single-Node Default: In-Process `moka` + Tokio Broadcast (Zero Valkey)
// ============================================================================

/// The most bytes the keys and values of one store hold together.
const MOST_BYTES: u64 = 256 * 1024 * 1024;

/// How often a server that forgets early says so at most.
const TOLD_EVERY: Duration = Duration::from_secs(60 * 60);

#[derive(Debug, Clone)]
pub(crate) struct TimedEntry {
    pub(crate) value: Held,
    pub(crate) expires_at: Instant,
}

impl TimedEntry {
    fn kept_for(ttl: Duration, value: String) -> Self {
        Self {
            value: Held::Text(value),
            expires_at: Instant::now() + ttl,
        }
    }

    /// Whether it is this text.
    fn holds(&self, text: &str) -> bool {
        self.value.text().is_ok_and(|held| held == text)
    }

    /// The whole number it counts.
    pub(crate) fn count(&self) -> Result<i64, CacheError> {
        let text = self.value.text()?;
        text.trim().parse().map_err(|_| not_an_integer())
    }
}

/// An entry leaves when its time is over, also where nobody asks for it again: `moka` never
/// answers with one that has expired, and clears it away by itself.
struct ByItsOwnTime;

impl Expiry<String, TimedEntry> for ByItsOwnTime {
    fn expire_after_create(
        &self,
        _: &String,
        entry: &TimedEntry,
        now: Instant,
    ) -> Option<Duration> {
        Some(entry.expires_at.saturating_duration_since(now))
    }

    fn expire_after_update(
        &self,
        _: &String,
        entry: &TimedEntry,
        now: Instant,
        _: Option<Duration>,
    ) -> Option<Duration> {
        Some(entry.expires_at.saturating_duration_since(now))
    }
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

/// Where a server without Valkey keeps what the next server needs when this one is killed.
pub trait KeptStore: CacheBackend + AtomicCacheBackend + KeptSets + std::fmt::Debug {}

impl<T: CacheBackend + AtomicCacheBackend + KeptSets + std::fmt::Debug> KeptStore for T {}

/// The keys of `namespaces` are in `store`, and never in the memory.
#[derive(Clone)]
struct KeptOutside {
    namespaces: &'static [&'static str],
    store: Arc<dyn KeptStore>,
}

/// Single-node in-process cache, lock manager, and broadcast pub/sub backend.
#[derive(Clone)]
pub struct LocalCacheBackend {
    kept_outside: Option<KeptOutside>,
    pub(crate) copied: Option<Arc<Copied>>,
    pub(crate) cache: Cache<String, TimedEntry>,
    /// Held by a script alone, and by all else that reads or changes the cache together.
    pub(crate) scripts: Arc<RwLock<()>>,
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

/// Counts a command that `client` was asked at `asked_at` and that ended as `result` says, and
/// says it in the trace that is open here.
pub(crate) fn record_redis_op<T>(
    client: &Client,
    operation: &str,
    asked_at: Instant,
    result: &Result<T, fred::error::Error>,
) {
    let duration = asked_at.elapsed();
    if calls_are_traced() {
        let config = client.client_config();
        let host = config.server.hosts().into_iter().next();
        let server = DatabaseServer {
            port: host.as_ref().map_or(0, |host| host.port),
            address: host.map(|host| host.host.to_string()).unwrap_or_default(),
            namespace: config.database.unwrap_or_default().to_string(),
        };
        let call = DatabaseCall {
            system: DbSystem::Redis,
            server: &server,
            pool: None,
            operation,
            statement: None,
        };
        let span = CallSpan::of_database(&call, duration);
        match result {
            Ok(_) => span.answered(),
            Err(error) => span.failed(&describe_redis_error(error), &error.to_string()),
        }
    }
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
    /// A store of at most `max_entries` entries, which hold at most 256 MiB together. A full one
    /// takes in what is new, and forgets what was not used for the longest time.
    pub fn new(max_entries: u64) -> Self {
        Self::with_limits(max_entries, MOST_BYTES, |cause| {
            record_moka_eviction(CacheTier::MemoryTtl, cause);
        })
    }

    /// [`new`](Self::new) for a server without Valkey, which keeps here what it would have kept
    /// there. The log says when it is full, since what it then forgets early may matter.
    pub fn in_place_of_valkey(max_entries: u64) -> Self {
        let told_at = Mutex::new(None);
        Self::with_limits(max_entries, MOST_BYTES, move |cause| {
            record_moka_eviction(CacheTier::MemoryTtl, cause);
            if cause == RemovalCause::Size && is_due(&mut told_at.lock(), Instant::now()) {
                tracing::warn!(
                    max_entries,
                    "The cache this server keeps in its own process is full, so it forgets early what was not used for the longest time: a limit may start again, and a message may be sent twice. Set up Valkey (VALKEY_HOST), which has room for more."
                );
            }
        })
    }

    fn with_limits(
        max_entries: u64,
        max_bytes: u64,
        on_removal: impl Fn(RemovalCause) + Send + Sync + 'static,
    ) -> Self {
        // An entry counts for as many as its share of the bytes goes into it, and at least for
        // itself. A single one always has room.
        let bytes_of_one = (max_bytes / max_entries.max(1)).max(1);
        let weight = move |key: &String, entry: &TimedEntry| -> u32 {
            let bytes = u64::try_from(key.len() + entry.value.bytes()).unwrap_or(u64::MAX);
            let entries = bytes.div_ceil(bytes_of_one).min(max_entries).max(1);
            u32::try_from(entries).unwrap_or(u32::MAX)
        };
        Self {
            kept_outside: None,
            copied: None,
            cache: Cache::builder()
                .max_capacity(max_entries)
                .weigher(weight)
                .eviction_policy(EvictionPolicy::lru())
                .expire_after(ByItsOwnTime)
                .eviction_listener(move |_key, _value, cause| on_removal(cause))
                .build(),
            scripts: Arc::new(RwLock::new(())),
            locks: Arc::new(Mutex::new(LocalLockTable::new())),
            channels: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// The same store, but for the texts and the sets of `namespaces`: they are read and written
    /// in `store` alone, so that they outlive this process. The key of such a value is its
    /// namespace, `-` or `:`, and its name.
    pub fn keeping_in(
        self,
        store: Arc<dyn KeptStore>,
        namespaces: &'static [&'static str],
    ) -> Self {
        Self {
            kept_outside: Some(KeptOutside { namespaces, store }),
            ..self
        }
    }

    /// Where the value of `key` is, when it is not in this process's memory.
    fn kept_outside(&self, key: &str) -> Option<&dyn KeptStore> {
        let kept = self.kept_outside.as_ref()?;
        let is_kept = kept
            .namespaces
            .iter()
            .any(|namespace| is_in_namespace(key, namespace));
        is_kept.then(|| kept.store.as_ref())
    }

    /// Runs pending `moka` maintenance tasks (such as capacity eviction callbacks) immediately.
    pub async fn run_pending_tasks(&self) {
        self.cache.run_pending_tasks();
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

/// Whether what was told at `told_at` is told again now, noting it.
fn is_due(told_at: &mut Option<Instant>, now: Instant) -> bool {
    let is_due = told_at.is_none_or(|told_at| now.duration_since(told_at) >= TOLD_EVERY);
    if is_due {
        *told_at = Some(now);
    }
    is_due
}

#[async_trait]
impl CacheBackend for LocalCacheBackend {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        if let Some(kept) = self.kept_outside(key) {
            return kept.get(key).await;
        }
        let found = {
            let _no_script = self.scripts.read();
            self.cache.get(key)
        };
        let outcome = if found.is_some() {
            CacheOutcome::Hit
        } else {
            CacheOutcome::Miss
        };
        count_cache_lookups(CacheTier::MemoryTtl, outcome, 1);
        found
            .map(|entry| entry.value.text().map(str::to_string))
            .transpose()
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
        if let Some(kept) = self.kept_outside(key) {
            return kept.set(key, value, ttl).await;
        }
        let _no_script = self.scripts.read();
        self.cache
            .insert(key.to_string(), TimedEntry::kept_for(ttl, value));
        self.note_change(key);
        Ok(())
    }

    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        if let Some(kept) = self.kept_outside(key) {
            return kept.delete(key).await;
        }
        let _no_script = self.scripts.read();
        self.cache.invalidate(key);
        self.note_change(key);
        Ok(())
    }

    async fn keys_starting_with(&self, prefix: &str) -> Result<Vec<String>, CacheError> {
        if let Some(kept) = self.kept_outside(prefix) {
            return kept.keys_starting_with(prefix).await;
        }
        let _no_script = self.scripts.read();
        let keys = self.cache.iter().map(|(key, _)| key);
        let found = keys.filter(|key| key.starts_with(prefix));
        Ok(found.map(Arc::unwrap_or_clone).collect())
    }

    /// Runs one at a time, and nothing else on the cache meanwhile.
    async fn run_script(
        &self,
        script: &CacheScript,
        keys: Vec<String>,
        args: Vec<String>,
    ) -> Result<Value, CacheError> {
        if let Some(key) = keys.iter().find(|key| self.kept_outside(key).is_some()) {
            let problem = format!("{key} is kept outside the process, where no script runs");
            return Err(CacheError::Backend(problem));
        }
        let _alone = self.scripts.write();
        let mut own = OwnKeys::new(&self.cache);
        let answer = script.run_in_rust(&mut own, &keys, &args);
        own.keep(|key| self.note_change(key));
        answer
    }

    fn kept_set(&self, key: &str) -> Option<&dyn KeptSets> {
        self.kept_outside(key).map(|kept| kept as &dyn KeptSets)
    }
}

/// What a counter holds after `updated`, where it was counted on.
fn count_after(updated: CompResult<String, TimedEntry>) -> Result<Option<u64>, CacheError> {
    match updated {
        CompResult::Inserted(entry) | CompResult::ReplacedWith(entry) => {
            let count = entry.into_value().count()?;
            Ok(Some(u64::try_from(count).unwrap_or(0)))
        }
        _ => Ok(None),
    }
}

/// Each runs under moka's lock on its key, so the ones on one key run one at a time. What it is
/// given has not expired.
#[async_trait]
impl AtomicCacheBackend for LocalCacheBackend {
    async fn set_if_absent(
        &self,
        key: &str,
        value: String,
        ttl: Duration,
    ) -> Result<bool, CacheError> {
        if let Some(kept) = self.kept_outside(key) {
            return kept.set_if_absent(key, value, ttl).await;
        }
        let _no_script = self.scripts.read();
        let stored = self
            .cache
            .entry_by_ref(key)
            .and_compute_with(|held| match held {
                Some(_) => Op::Nop,
                None => Op::Put(TimedEntry::kept_for(ttl, value)),
            });
        self.note_change(key);
        Ok(matches!(stored, CompResult::Inserted(_)))
    }

    async fn take(&self, key: &str) -> Result<Option<String>, CacheError> {
        if let Some(kept) = self.kept_outside(key) {
            return kept.take(key).await;
        }
        let _no_script = self.scripts.read();
        let take = |held: Option<Entry<String, TimedEntry>>| {
            // One that has expired may not be cleared away yet: it is not handed over.
            let Some(held) = held else {
                return Ok(Op::Nop);
            };
            held.value().value.text()?;
            Ok::<_, CacheError>(Op::Remove)
        };
        let taken = self.cache.entry_by_ref(key).and_try_compute_with(take)?;
        self.note_change(key);
        match taken {
            CompResult::Removed(taken) => Ok(Some(taken.value().value.text()?.to_string())),
            _ => Ok(None),
        }
    }

    async fn delete_if_value(&self, key: &str, expected: &str) -> Result<bool, CacheError> {
        if let Some(kept) = self.kept_outside(key) {
            return kept.delete_if_value(key, expected).await;
        }
        let _no_script = self.scripts.read();
        let deleted = self.cache.entry_by_ref(key).and_compute_with(|held| {
            if held.is_some_and(|held| held.value().holds(expected)) {
                Op::Remove
            } else {
                Op::Nop
            }
        });
        self.note_change(key);
        Ok(matches!(deleted, CompResult::Removed(_)))
    }

    async fn increment_by_with_expiry(
        &self,
        key: &str,
        delta: u64,
        ttl: Duration,
    ) -> Result<u64, CacheError> {
        if let Some(kept) = self.kept_outside(key) {
            return kept.increment_by_with_expiry(key, delta, ttl).await;
        }
        let delta = i64::try_from(delta).map_err(|_| not_an_integer())?;
        let count_on = |held: Option<Entry<String, TimedEntry>>| {
            // The window starts with the first increment and never moves after it.
            let held = held
                .map(Entry::into_value)
                .unwrap_or_else(|| TimedEntry::kept_for(ttl, "0".to_string()));
            let count = held.count()?.checked_add(delta);
            Ok::<_, CacheError>(Op::Put(TimedEntry {
                value: Held::Text(count.ok_or_else(not_an_integer)?.to_string()),
                expires_at: held.expires_at,
            }))
        };
        let _no_script = self.scripts.read();
        let updated = self
            .cache
            .entry_by_ref(key)
            .and_try_compute_with(count_on)?;
        self.note_change(key);
        count_after(updated)?
            .ok_or_else(|| CacheError::Backend("counter entry was not updated".to_string()))
    }

    async fn increment_if_below(
        &self,
        key: &str,
        limit: u64,
        ttl: Duration,
    ) -> Result<Option<u64>, CacheError> {
        if let Some(kept) = self.kept_outside(key) {
            return kept.increment_if_below(key, limit, ttl).await;
        }
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let count_on = |held: Option<Entry<String, TimedEntry>>| {
            let held = held.map(Entry::into_value);
            let current = held.as_ref().map_or(Ok(0), TimedEntry::count)?;
            if current >= limit {
                return Ok::<_, CacheError>(Op::Nop);
            }
            let count = current.checked_add(1).ok_or_else(not_an_integer)?;
            // The window starts with the first increment and never moves after it.
            let mut counted = TimedEntry::kept_for(ttl, count.to_string());
            if let Some(held) = held.filter(|_| count != 1) {
                counted.expires_at = held.expires_at;
            }
            Ok(Op::Put(counted))
        };
        let _no_script = self.scripts.read();
        let updated = self
            .cache
            .entry_by_ref(key)
            .and_try_compute_with(count_on)?;
        self.note_change(key);
        count_after(updated)
    }

    async fn increment_if_exists(&self, key: &str) -> Result<Option<u64>, CacheError> {
        if let Some(kept) = self.kept_outside(key) {
            return kept.increment_if_exists(key).await;
        }
        let count_on = |held: Option<Entry<String, TimedEntry>>| {
            let Some(held) = held.map(Entry::into_value) else {
                return Ok::<_, CacheError>(Op::Nop);
            };
            let count = held.count()?.checked_add(1).ok_or_else(not_an_integer)?;
            Ok(Op::Put(TimedEntry {
                value: Held::Text(count.to_string()),
                expires_at: held.expires_at,
            }))
        };
        let _no_script = self.scripts.read();
        let updated = self
            .cache
            .entry_by_ref(key)
            .and_try_compute_with(count_on)?;
        self.note_change(key);
        count_after(updated)
    }

    async fn set_if_changed(
        &self,
        key: &str,
        value: String,
        ttl: Duration,
    ) -> Result<bool, CacheError> {
        if let Some(kept) = self.kept_outside(key) {
            return kept.set_if_changed(key, value, ttl).await;
        }
        let _no_script = self.scripts.read();
        let updated = self.cache.entry_by_ref(key).and_compute_with(|held| {
            if held.is_some_and(|held| held.value().holds(&value)) {
                Op::Nop
            } else {
                Op::Put(TimedEntry::kept_for(ttl, value))
            }
        });
        self.note_change(key);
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
        if let Some(kept) = self.kept_outside(key) {
            return kept.start_paced_attempt(key, now_ms, pace).await;
        }
        let mut decided = None;
        let decide = |held: Option<Entry<String, TimedEntry>>| {
            let counted = match &held {
                None => AttemptsInARow::default(),
                Some(held) => {
                    AttemptsInARow::from_value(held.value().value.text()?).ok_or_else(|| {
                        CacheError::Backend("the attempts in a row cannot be read".to_string())
                    })?
                }
            };
            let (after, attempt) = counted.attempt(now_ms, pace);
            decided = Some(attempt);
            Ok::<_, CacheError>(match attempt {
                PacedAttempt::Waiting { .. } => Op::Nop,
                PacedAttempt::Allowed { .. } => {
                    Op::Put(TimedEntry::kept_for(pace.forgotten_after, after.to_value()))
                }
            })
        };
        let _no_script = self.scripts.read();
        self.cache.entry_by_ref(key).and_try_compute_with(decide)?;
        self.note_change(key);
        decided.ok_or_else(|| CacheError::Backend("the attempt was not counted".to_string()))
    }

    async fn count_failed_sign_in(
        &self,
        key: &str,
        now_ms: i64,
        bound: &FailedSignInBound,
    ) -> Result<FailedSignInCount, CacheError> {
        if let Some(kept) = self.kept_outside(key) {
            return kept.count_failed_sign_in(key, now_ms, bound).await;
        }
        let mut decided = None;
        let decide = |held: Option<Entry<String, TimedEntry>>| {
            let counted = match &held {
                None => FailedSignInsCounted::default(),
                Some(held) => FailedSignInsCounted::from_value(held.value().value.text()?)
                    .ok_or_else(|| {
                        CacheError::Backend("the failed sign-ins cannot be read".to_string())
                    })?,
            };
            let (after, count) = counted.attempt(now_ms, bound);
            decided = Some(count);
            Ok::<_, CacheError>(Op::Put(TimedEntry::kept_for(
                bound.kept_for,
                after.to_value(),
            )))
        };
        let _no_script = self.scripts.read();
        self.cache.entry_by_ref(key).and_try_compute_with(decide)?;
        self.note_change(key);
        decided.ok_or_else(|| CacheError::Backend("the failed sign-in was not counted".to_string()))
    }
}

/// A lock whose key a copy is kept of is a memory, such as "this request was taken already": it is
/// kept as a value, as Valkey keeps every lock, and outlives the process with the others. Any
/// other ends with the process.
#[async_trait]
impl DistributedLock for LocalCacheBackend {
    async fn acquire(&self, key: &str, ttl: Duration) -> Result<Option<LockLease>, CacheError> {
        if self.is_copied(key) {
            let token = Uuid::new_v4().to_string();
            let is_free = self.set_if_absent(key, token.clone(), ttl).await?;
            return Ok(is_free.then(|| LockLease {
                key: key.to_string(),
                token,
            }));
        }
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
        if self.is_copied(&lease.key) {
            return self.delete_if_value(&lease.key, &lease.token).await;
        }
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
        if self.is_copied(&lease.key) {
            let _no_script = self.scripts.read();
            let extended = self
                .cache
                .entry_by_ref(&lease.key)
                .and_compute_with(|held| {
                    if held.is_some_and(|held| held.value().holds(&lease.token)) {
                        Op::Put(TimedEntry::kept_for(ttl, lease.token.clone()))
                    } else {
                        Op::Nop
                    }
                });
            self.note_change(&lease.key);
            return Ok(matches!(extended, CompResult::ReplacedWith(_)));
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn store(max_entries: u64, max_bytes: u64) -> LocalCacheBackend {
        LocalCacheBackend::with_limits(max_entries, max_bytes, |_| {})
    }

    async fn holds(store: &LocalCacheBackend, keys: &[&str]) -> Result<Vec<bool>, CacheError> {
        let mut held = Vec::new();
        for key in keys {
            held.push(store.get(key).await?.is_some());
        }
        Ok(held)
    }

    #[tokio::test]
    async fn what_a_store_holds_is_limited_in_bytes_as_well() -> Result<(), CacheError> {
        // Ten entries, or 1,000 bytes: what holds more than 100 bytes counts for more than one.
        let store = store(10, 1_000);
        let ttl = Duration::from_secs(60);
        for key in ["a", "b", "c", "d"] {
            store.set(key, "x".repeat(99), ttl).await?;
        }
        store.set("large", "x".repeat(595), ttl).await?;
        store.run_pending_tasks().await;
        assert_eq!(
            holds(&store, &["a", "b", "c", "d", "large"]).await?,
            [true; 5]
        );

        // One more has no room: what was not used for the longest time goes.
        store.set("e", "x".to_string(), ttl).await?;
        store.run_pending_tasks().await;
        assert_eq!(
            holds(&store, &["a", "b", "c", "d", "large", "e"]).await?,
            [false, true, true, true, true, true]
        );

        // What is larger than the whole store is kept all the same, alone.
        store.set("huge", "x".repeat(5_000), ttl).await?;
        store.run_pending_tasks().await;
        assert_eq!(
            holds(&store, &["b", "large", "e", "huge"]).await?,
            [false, false, false, true]
        );
        Ok(())
    }

    #[test]
    fn a_full_store_is_told_once_an_hour() {
        let start = Instant::now();
        let mut told_at = None;
        assert!(is_due(&mut told_at, start));
        assert!(!is_due(&mut told_at, start + Duration::from_secs(3_599)));
        assert!(is_due(&mut told_at, start + Duration::from_secs(3_600)));
        assert!(!is_due(&mut told_at, start + Duration::from_secs(3_601)));
    }
}
