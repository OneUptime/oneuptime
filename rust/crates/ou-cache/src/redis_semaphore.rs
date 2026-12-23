//! redis-semaphore 5.6.1's `Mutex` and `Semaphore` (a lock, and a pool of permits), as
//! OneUptime's `Infrastructure/Semaphore.ts` takes them: on Valkey with the library's own
//! keys, Lua scripts and timings, so a lock or a permit taken here and one Node takes wait
//! for each other; and in the process, for a server with no Valkey (the single-node mode).
//!
//! - [`Semaphore::lock`] takes the lock `mutex:<namespace>-<key>`: a string holding its
//!   holder's identifier for `lockTimeout`, tried for until `acquireTimeout` runs out, and
//!   re-asserted on a timer until it is given back ([`Semaphore::release`]).
//!   [`Semaphore::keep_lock`] re-asserts it at a step its holder picks instead.
//! - [`Semaphore::acquire_permit`] takes one of `limit` permits of the pool
//!   `semaphore:<namespace>-<key>`: a sorted set of its holders, each scored by when it
//!   last re-asserted its permit. [`Semaphore::release_permit`] gives it back.
//!
//! A refresh that finds a lock or a permit gone marks it lost (`is_acquired` turns false),
//! stops refreshing it and tells the holder's `on_lock_lost`, or logs it. A refresh Valkey
//! cannot answer is logged and tried again at the next tick. A handle dropped without
//! being given back stops being refreshed, so what it held runs out after its
//! `lockTimeout`, where Node's timer kept it for as long as the process lived.
//!
//! The in-process locks and pools are the process's own: a lock taken here in one
//! process excludes no other process. That is all a server with no Valkey has.

use crate::ValkeyCacheBackend;
use fred::clients::Client;
use fred::interfaces::{ClientLike, KeysInterface, LuaInterface};
use fred::types::{ClusterHash, CustomCommand, Expiration, SetOptions};
use ou_runtime::app_metrics::cache::{
    count_semaphore_lock_lost, record_semaphore_acquire, SemaphoreKind, SemaphoreOutcome,
};
use parking_lot::Mutex as SyncMutex;
use rand::Rng;
use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use thiserror::Error;
use tokio::task::JoinHandle;
use tokio::time::{Instant, MissedTickBehavior};
use uuid::Uuid;

/// How long a lock or a permit lasts each time it is taken or refreshed, when its taker
/// does not say (`Semaphore.lock`'s and `Semaphore.acquirePermit`'s 5000 ms).
pub const DEFAULT_LOCK_TIMEOUT: Duration = Duration::from_millis(5_000);

/// How long a taker tries for a lock or a permit someone else holds, when it does not say
/// (redis-semaphore's `defaultTimeoutOptions.acquireTimeout`).
pub const DEFAULT_ACQUIRE_TIMEOUT: Duration = Duration::from_millis(10_000);

/// The wait after each try of a taker that tries once (redis-semaphore's
/// `defaultTimeoutOptions.retryInterval`): the library waits it after its last try too.
pub const SINGLE_TRY_RETRY_INTERVAL: Duration = Duration::from_millis(10);

/// The shortest wait between two tries, when the taker does not say
/// (`DEFAULT_RETRY_INTERVAL_MIN_IN_MS`, #12181).
pub const DEFAULT_RETRY_INTERVAL_MIN: Duration = Duration::from_millis(50);

/// The longest wait between two tries, when the taker does not say
/// (`DEFAULT_RETRY_INTERVAL_MAX_IN_MS`): each call draws one from the shortest to this.
pub const DEFAULT_RETRY_INTERVAL_MAX: Duration = Duration::from_millis(100);

/// How long Valkey may take to answer about a lock or a permit, for a client that sets no limit
/// of its own (`VALKEY_COMMAND_TIMEOUT_MS`): as long as Node's took. Without one, what is asked
/// while the connection is down waits for as long as Valkey is away.
const ANSWERS_WITHIN: Duration = Duration::from_secs(10);

/// What `acquirePermit` says to a pool of no permits.
pub const PERMIT_LIMIT_ERROR: &str = "Semaphore permit limit must be a positive integer";

/// redis-semaphore's `expireIfEqualLua`, a held lock's refresh, byte for byte: its SHA1 is
/// the one Node's `EVALSHA` names.
const EXPIRE_IF_EQUAL_LUA: &str = concat!(
    "\n",
    "  local key = KEYS[1]\n",
    "  local identifier = ARGV[1]\n",
    "  local lockTimeout = ARGV[2]\n",
    "\n",
    "  local value = redis.call('get', key)\n",
    "\n",
    "  if value == identifier then\n",
    "    redis.call('pexpire', key, lockTimeout)\n",
    "    return 1\n",
    "  end\n",
    "\n",
    "  return 0\n",
    "  ",
);

/// The SHA1 of [`EXPIRE_IF_EQUAL_LUA`].
const EXPIRE_IF_EQUAL_SHA1: &str = "594683e49a64ebaf975caf5f8079a1d097c438f1";

/// redis-semaphore's `delIfEqualLua`, a lock given back, byte for byte.
const DEL_IF_EQUAL_LUA: &str = concat!(
    "\n",
    "  local key = KEYS[1]\n",
    "  local identifier = ARGV[1]\n",
    "\n",
    "  if redis.call('get', key) == identifier then\n",
    "    return redis.call('del', key)\n",
    "  end\n",
    "\n",
    "  return 0\n",
    "  ",
);

/// The SHA1 of [`DEL_IF_EQUAL_LUA`].
const DEL_IF_EQUAL_SHA1: &str = "7157921a7cc7cfba979acf6d63f073151df17d12";

/// redis-semaphore's semaphore `acquireLua`, a permit's try, byte for byte.
const PERMIT_ACQUIRE_LUA: &str = concat!(
    "\n",
    "  local key = KEYS[1]\n",
    "  local limit = tonumber(ARGV[1])\n",
    "  local identifier = ARGV[2]\n",
    "  local lockTimeout = tonumber(ARGV[3])\n",
    "  local now = tonumber(ARGV[4])\n",
    "  local expiredTimestamp = now - lockTimeout\n",
    "\n",
    "  redis.call('zremrangebyscore', key, '-inf', expiredTimestamp)\n",
    "\n",
    "  if redis.call('zcard', key) < limit then\n",
    "    redis.call('zadd', key, now, identifier)\n",
    "    redis.call('pexpire', key, lockTimeout)\n",
    "    return 1\n",
    "  else\n",
    "    return 0\n",
    "  end",
);

/// The SHA1 of [`PERMIT_ACQUIRE_LUA`].
const PERMIT_ACQUIRE_SHA1: &str = "43ebdb49120d170e08af560cb4e46e36f8585936";

/// redis-semaphore's semaphore `refreshLua`, a held permit's refresh, byte for byte.
const PERMIT_REFRESH_LUA: &str = concat!(
    "\n",
    "  local key = KEYS[1]\n",
    "  local limit = tonumber(ARGV[1])\n",
    "  local identifier = ARGV[2]\n",
    "  local lockTimeout = tonumber(ARGV[3])\n",
    "  local now = tonumber(ARGV[4])\n",
    "  local expiredTimestamp = now - lockTimeout\n",
    "\n",
    "  redis.call('zremrangebyscore', key, '-inf', expiredTimestamp)\n",
    "\n",
    "  if redis.call('zscore', key, identifier) then\n",
    "    redis.call('zadd', key, now, identifier)\n",
    "    redis.call('pexpire', key, lockTimeout)\n",
    "    return 1\n",
    "  else\n",
    "    return 0\n",
    "  end",
);

/// The SHA1 of [`PERMIT_REFRESH_LUA`].
const PERMIT_REFRESH_SHA1: &str = "999a49a1d07671a8027165641001f5bad44608b3";

/// The in-process store sweeps out what ran out once it holds this many keys, and then
/// each time it holds twice as many as its last sweep left.
const IN_PROCESS_SWEEP_FLOOR: usize = 1_024;

/// What a lock or a permit is, as redis-semaphore names it in its keys and errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockKind {
    /// A lock (redis-semaphore's `Mutex`, `mutex:` keys).
    Mutex,
    /// A permit of a pool (redis-semaphore's `Semaphore`, `semaphore:` keys).
    Semaphore,
}

impl fmt::Display for LockKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Mutex => "mutex",
            Self::Semaphore => "semaphore",
        })
    }
}

/// Why a lock or a permit was not taken, kept or given back.
#[derive(Debug, Error)]
pub enum SemaphoreError {
    /// It was not taken within its `acquireTimeout` or `acquireAttemptsLimit`
    /// (redis-semaphore's `TimeoutError`, Node's `SemaphoreLockTimeoutError`).
    #[error("Acquire {kind} {key} timeout")]
    Timeout {
        /// A lock or a permit.
        kind: LockKind,
        /// Its key in Valkey (`mutex:<namespace>-<key>`, `semaphore:<namespace>-<key>`).
        key: String,
    },
    /// What was asked cannot be taken (a pool of no permits).
    #[error("{0}")]
    Invalid(String),
    /// Valkey could not be reached, or refused a command.
    #[error("{0}")]
    Valkey(String),
}

impl SemaphoreError {
    /// Whether it was not taken in time, someone else holding it (Node's
    /// `err instanceof SemaphoreLockTimeoutError`).
    pub fn is_timeout(&self) -> bool {
        matches!(self, Self::Timeout { .. })
    }
}

impl From<fred::error::Error> for SemaphoreError {
    fn from(error: fred::error::Error) -> Self {
        Self::Valkey(error.to_string())
    }
}

/// A refresh found a held lock or permit gone (redis-semaphore's `LostLockError`): it ran
/// out, or Valkey lost it, and someone else may hold it now.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("Lost {kind} for key {key}")]
pub struct LostLockError {
    /// A lock or a permit.
    pub kind: LockKind,
    /// Its key in Valkey.
    pub key: String,
}

/// What a holder is told when a refresh finds what it held gone (`onLockLost`).
pub type LockLostCallback = Arc<dyn Fn(LostLockError) + Send + Sync>;

/// A lock to take ([`Semaphore::lock`]): `Semaphore.lock`'s data. Each option left `None`
/// takes `Semaphore.ts`'s default, and a zero one is taken as unset, as Node's checks of
/// them read a zero.
#[derive(Clone, Default)]
pub struct LockRequest {
    /// What the lock is for: its key is `mutex:<namespace>-<key>`.
    pub namespace: String,
    /// Which one of them, as Node prints it (an id lowercase).
    pub key: String,
    /// How long it lasts each time it is taken or refreshed: [`DEFAULT_LOCK_TIMEOUT`].
    pub lock_timeout: Option<Duration>,
    /// How long to try for it while someone else holds it: [`DEFAULT_ACQUIRE_TIMEOUT`].
    pub acquire_timeout: Option<Duration>,
    /// How many tries at most: as many as fit in `acquire_timeout`.
    pub acquire_attempts_limit: Option<u32>,
    /// The wait after each try that found it held: drawn for each call from
    /// [`DEFAULT_RETRY_INTERVAL_MIN`] to [`DEFAULT_RETRY_INTERVAL_MAX`], or
    /// [`SINGLE_TRY_RETRY_INTERVAL`] for a taker that tries once.
    pub retry_interval: Option<Duration>,
    /// How often a held lock is refreshed: 80% of `lock_timeout`; zero never refreshes it,
    /// so it lasts `lock_timeout` from when it was taken or last kept.
    pub refresh_interval: Option<Duration>,
    /// Told when a refresh finds the lock gone; when unset, that is logged.
    pub on_lock_lost: Option<LockLostCallback>,
}

impl LockRequest {
    /// The lock of `key` in `namespace`, with every option at its default.
    pub fn new(namespace: impl Into<String>, key: impl Into<String>) -> Self {
        Self {
            namespace: namespace.into(),
            key: key.into(),
            ..Self::default()
        }
    }
}

impl fmt::Debug for LockRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LockRequest")
            .field("namespace", &self.namespace)
            .field("key", &self.key)
            .field("lock_timeout", &self.lock_timeout)
            .field("acquire_timeout", &self.acquire_timeout)
            .field("acquire_attempts_limit", &self.acquire_attempts_limit)
            .field("retry_interval", &self.retry_interval)
            .field("refresh_interval", &self.refresh_interval)
            .field("has_on_lock_lost", &self.on_lock_lost.is_some())
            .finish()
    }
}

/// A permit to take ([`Semaphore::acquire_permit`]): `Semaphore.acquirePermit`'s data.
/// Unlike a lock's, a zero `acquire_timeout`, `acquire_attempts_limit` or `retry_interval`
/// is kept (no time, no try, no wait), as `acquirePermit` keeps any it is given. A held
/// permit is refreshed every 80% of its `lock_timeout`.
#[derive(Clone, Default)]
pub struct PermitRequest {
    /// What the pool is for: its key is `semaphore:<namespace>-<key>`.
    pub namespace: String,
    /// Which one of them.
    pub key: String,
    /// How many hold a permit of it at once, at most: a positive number.
    pub limit: u32,
    /// How long a permit lasts each time it is taken or refreshed: [`DEFAULT_LOCK_TIMEOUT`]
    /// when unset or zero.
    pub lock_timeout: Option<Duration>,
    /// How long to try for one while the pool is full: [`DEFAULT_ACQUIRE_TIMEOUT`].
    pub acquire_timeout: Option<Duration>,
    /// How many tries at most: as many as fit in `acquire_timeout`.
    pub acquire_attempts_limit: Option<u32>,
    /// The wait after each try that found the pool full: drawn as a lock's is.
    pub retry_interval: Option<Duration>,
    /// Told when a refresh finds the permit gone; when unset, that is logged.
    pub on_lock_lost: Option<LockLostCallback>,
}

impl PermitRequest {
    /// A permit of the pool of `key` in `namespace`, which `limit` hold at once at most,
    /// with every option at its default.
    pub fn new(namespace: impl Into<String>, key: impl Into<String>, limit: u32) -> Self {
        Self {
            namespace: namespace.into(),
            key: key.into(),
            limit,
            ..Self::default()
        }
    }
}

impl fmt::Debug for PermitRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PermitRequest")
            .field("namespace", &self.namespace)
            .field("key", &self.key)
            .field("limit", &self.limit)
            .field("lock_timeout", &self.lock_timeout)
            .field("acquire_timeout", &self.acquire_timeout)
            .field("acquire_attempts_limit", &self.acquire_attempts_limit)
            .field("retry_interval", &self.retry_interval)
            .field("has_on_lock_lost", &self.on_lock_lost.is_some())
            .finish()
    }
}

/// Takes, keeps and gives back locks and permits (Node's `Semaphore`), on Valkey or in the
/// process. Clones share their connection.
#[derive(Clone)]
pub struct Semaphore {
    store: Store,
}

impl fmt::Debug for Semaphore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Semaphore")
            .field(
                "store",
                &match self.store {
                    Store::Valkey(..) => "valkey",
                    Store::InProcess(_) => "in-process",
                },
            )
            .finish()
    }
}

impl Semaphore {
    /// Locks and permits on the Valkey `client` is connected to.
    pub fn new(client: Client) -> Self {
        let own_limit = client.perf_config().default_command_timeout;
        let answers_within = if own_limit.is_zero() {
            ANSWERS_WITHIN
        } else {
            own_limit
        };
        Self {
            store: Store::Valkey(client, answers_within),
        }
    }

    /// Locks and permits of this process alone, for a server with no Valkey: every
    /// semaphore made so shares them.
    pub fn in_process() -> Self {
        static STORE: OnceLock<Arc<InProcessStore>> = OnceLock::new();
        Self {
            store: Store::InProcess(STORE.get_or_init(Arc::default).clone()),
        }
    }

    /// Locks and permits on `valkey`, through its connection; in the process when the
    /// server has no Valkey.
    pub fn from_backend(valkey: Option<&ValkeyCacheBackend>) -> Self {
        match valkey {
            Some(valkey) => Self::new(valkey.client().clone()),
            None => Self::in_process(),
        }
    }

    /// Whether Valkey can be asked now: false while its connection is down, when a caller that
    /// can do without a lock need not wait for the answer. The process's own are always there.
    pub fn is_connected(&self) -> bool {
        match &self.store {
            Store::Valkey(client, _) => client.is_connected(),
            Store::InProcess(_) => true,
        }
    }

    /// Takes the lock `request` names (`Semaphore.lock`), trying until it is free or its
    /// `acquire_timeout` or `acquire_attempts_limit` runs out, and refreshes it until it is
    /// given back.
    ///
    /// # Errors
    ///
    /// [`SemaphoreError::Timeout`] when someone else held it for as long as it was tried
    /// for, and [`SemaphoreError::Valkey`] when Valkey could not be asked: either way the
    /// caller does not hold it.
    pub async fn lock(&self, request: LockRequest) -> Result<HeldLock, SemaphoreError> {
        let lock_timeout = millis(request.lock_timeout)
            .filter(|ms| *ms > 0)
            .unwrap_or(ms_of(DEFAULT_LOCK_TIMEOUT));
        let tries = Tries {
            acquire_timeout: millis(request.acquire_timeout)
                .filter(|ms| *ms > 0)
                .unwrap_or(ms_of(DEFAULT_ACQUIRE_TIMEOUT)),
            attempts_limit: request.acquire_attempts_limit.filter(|limit| *limit > 0),
            retry_interval: millis(request.retry_interval)
                .filter(|ms| *ms > 0)
                .or_else(|| drawn_retry_interval(request.acquire_attempts_limit))
                .unwrap_or(ms_of(SINGLE_TRY_RETRY_INTERVAL)),
            refresh_interval: millis(request.refresh_interval)
                .unwrap_or_else(|| default_refresh_interval(lock_timeout)),
        };
        let held = Held::new(
            self.store.clone(),
            LockKind::Mutex,
            &request.namespace,
            format!("mutex:{}-{}", request.namespace, request.key),
            0,
            lock_timeout,
            request.on_lock_lost,
        );
        Ok(HeldLock {
            holding: take(held, tries).await?,
        })
    }

    /// Refreshes `lock` for another `lock_timeout` from now (`Semaphore.keepLock`), at a
    /// step its holder picks. True when it was still this holder's, and now lasts another
    /// `lock_timeout`; false when it was given back, ran out or was lost (someone else may
    /// hold it now), without asking Valkey when it is known to be.
    ///
    /// # Errors
    ///
    /// [`SemaphoreError::Valkey`] when Valkey could not be asked.
    pub async fn keep_lock(&self, lock: &HeldLock) -> Result<bool, SemaphoreError> {
        if !lock.is_acquired() {
            return Ok(false);
        }
        let kept = lock.holding.held.refresh().await?;
        // Found gone: lost before it was given back (`keepLock`'s `recordSemaphoreLockLost`).
        if !kept {
            lock.holding.held.count_lost();
        }
        Ok(kept)
    }

    /// Gives `lock` back (`Semaphore.release`): it stops being refreshed and, when it is
    /// still this holder's, is deleted. A lock lost already is left as it is.
    ///
    /// # Errors
    ///
    /// [`SemaphoreError::Valkey`] when Valkey could not be asked: the lock then runs out
    /// after its `lock_timeout`.
    pub async fn release(&self, lock: &HeldLock) -> Result<(), SemaphoreError> {
        lock.holding.release().await
    }

    /// Takes one permit of the pool `request` names (`Semaphore.acquirePermit`), trying
    /// until one is free or its `acquire_timeout` or `acquire_attempts_limit` runs out, and
    /// refreshes it until it is given back.
    ///
    /// # Errors
    ///
    /// [`SemaphoreError::Invalid`] for a pool of no permits, [`SemaphoreError::Timeout`]
    /// when the pool was full for as long as it was tried for, and
    /// [`SemaphoreError::Valkey`] when Valkey could not be asked.
    pub async fn acquire_permit(
        &self,
        request: PermitRequest,
    ) -> Result<HeldPermit, SemaphoreError> {
        if request.limit == 0 {
            return Err(SemaphoreError::Invalid(PERMIT_LIMIT_ERROR.to_string()));
        }
        let lock_timeout = millis(request.lock_timeout)
            .filter(|ms| *ms > 0)
            .unwrap_or(ms_of(DEFAULT_LOCK_TIMEOUT));
        let tries = Tries {
            acquire_timeout: millis(request.acquire_timeout)
                .unwrap_or(ms_of(DEFAULT_ACQUIRE_TIMEOUT)),
            attempts_limit: request.acquire_attempts_limit,
            retry_interval: millis(request.retry_interval)
                .or_else(|| drawn_retry_interval(request.acquire_attempts_limit))
                .unwrap_or(ms_of(SINGLE_TRY_RETRY_INTERVAL)),
            refresh_interval: default_refresh_interval(lock_timeout),
        };
        let held = Held::new(
            self.store.clone(),
            LockKind::Semaphore,
            &request.namespace,
            format!("semaphore:{}-{}", request.namespace, request.key),
            request.limit,
            lock_timeout,
            request.on_lock_lost,
        );
        Ok(HeldPermit {
            holding: take(held, tries).await?,
        })
    }

    /// Gives `permit` back (`Semaphore.releasePermit`): it stops being refreshed and leaves
    /// its pool.
    ///
    /// # Errors
    ///
    /// [`SemaphoreError::Valkey`] when Valkey could not be asked: the permit then lapses
    /// after its `lock_timeout`.
    pub async fn release_permit(&self, permit: &HeldPermit) -> Result<(), SemaphoreError> {
        permit.holding.release().await
    }
}

/// A lock [`Semaphore::lock`] took (Node's `SemaphoreMutex`).
#[derive(Debug)]
pub struct HeldLock {
    holding: Holding,
}

impl HeldLock {
    /// Whether it is still held: false once given back, or once a refresh found it gone
    /// (`mutex.isAcquired`).
    pub fn is_acquired(&self) -> bool {
        self.holding.held.acquired.load(Ordering::SeqCst)
    }

    /// Its holder's identifier, the value of its key (`mutex.identifier`).
    pub fn identifier(&self) -> &str {
        &self.holding.held.identifier
    }

    /// Its key in Valkey, `mutex:<namespace>-<key>`.
    pub fn key(&self) -> &str {
        &self.holding.held.key
    }
}

/// A permit [`Semaphore::acquire_permit`] took (Node's `SemaphorePermit`).
#[derive(Debug)]
pub struct HeldPermit {
    holding: Holding,
}

impl HeldPermit {
    /// Whether it is still held: false once given back, or once a refresh found it gone.
    pub fn is_acquired(&self) -> bool {
        self.holding.held.acquired.load(Ordering::SeqCst)
    }

    /// Its holder's identifier, its member of the pool.
    pub fn identifier(&self) -> &str {
        &self.holding.held.identifier
    }

    /// Its pool's key in Valkey, `semaphore:<namespace>-<key>`.
    pub fn key(&self) -> &str {
        &self.holding.held.key
    }
}

/// How a lock or a permit is tried for, and refreshed once taken, in milliseconds
/// (redis-semaphore's `AcquireOptions` and `refreshInterval`).
struct Tries {
    acquire_timeout: u64,
    /// `None`: as many as fit in `acquire_timeout`.
    attempts_limit: Option<u32>,
    retry_interval: u64,
    /// Zero: never.
    refresh_interval: u64,
}

/// A lock or a permit, taken or to take (redis-semaphore's `Lock`).
struct Held {
    store: Store,
    kind: LockKind,
    /// The namespace it is counted under (`semaphore.namespace`).
    namespace: String,
    key: String,
    identifier: String,
    /// A pool's size; unused for a lock.
    limit: u32,
    /// Milliseconds.
    lock_timeout: u64,
    acquired: AtomicBool,
    on_lock_lost: Option<LockLostCallback>,
}

impl Held {
    fn new(
        store: Store,
        kind: LockKind,
        namespace: &str,
        key: String,
        limit: u32,
        lock_timeout: u64,
        on_lock_lost: Option<LockLostCallback>,
    ) -> Self {
        Self {
            store,
            kind,
            namespace: namespace.to_string(),
            key,
            identifier: Uuid::new_v4().to_string(),
            limit,
            lock_timeout,
            acquired: AtomicBool::new(false),
            on_lock_lost,
        }
    }

    /// What it is counted as (`semaphore.kind`).
    fn counted_kind(&self) -> SemaphoreKind {
        match self.kind {
            LockKind::Mutex => SemaphoreKind::Lock,
            LockKind::Semaphore => SemaphoreKind::Permit,
        }
    }

    /// Counts it lost before it was given back (`recordSemaphoreLockLost`).
    fn count_lost(&self) {
        count_semaphore_lock_lost(self.counted_kind(), &self.namespace);
    }

    /// One try (`_acquire`'s): whether it was free, and is now this holder's.
    async fn try_once(&self) -> Result<bool, SemaphoreError> {
        match self.kind {
            LockKind::Mutex => {
                self.store
                    .set_if_absent(&self.key, &self.identifier, self.lock_timeout)
                    .await
            }
            LockKind::Semaphore => {
                self.store
                    .add_holder(
                        &self.key,
                        self.limit,
                        &self.identifier,
                        self.lock_timeout,
                        now_in_ms(),
                    )
                    .await
            }
        }
    }

    /// A refresh (`_refresh`): whether it was still this holder's, and now lasts another
    /// `lock_timeout`.
    async fn refresh(&self) -> Result<bool, SemaphoreError> {
        match self.kind {
            LockKind::Mutex => {
                self.store
                    .expire_if_equal(&self.key, &self.identifier, self.lock_timeout)
                    .await
            }
            LockKind::Semaphore => {
                self.store
                    .renew_holder(
                        &self.key,
                        self.limit,
                        &self.identifier,
                        self.lock_timeout,
                        now_in_ms(),
                    )
                    .await
            }
        }
    }

    /// Gives it back (`_release`).
    async fn give_back(&self) -> Result<(), SemaphoreError> {
        match self.kind {
            LockKind::Mutex => {
                self.store
                    .delete_if_equal(&self.key, &self.identifier)
                    .await
            }
            LockKind::Semaphore => self.store.remove_holder(&self.key, &self.identifier).await,
        }
    }
}

/// A taken lock or permit and its refresh timer.
struct Holding {
    held: Arc<Held>,
    refresher: SyncMutex<Option<JoinHandle<()>>>,
}

impl fmt::Debug for Holding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Holding")
            .field("key", &self.held.key)
            .field("identifier", &self.held.identifier)
            .field("acquired", &self.held.acquired.load(Ordering::SeqCst))
            .finish()
    }
}

impl Holding {
    /// Stops the refresh timer (`stopRefresh`).
    fn stop_refresh(&self) {
        if let Some(refresher) = self.refresher.lock().take() {
            refresher.abort();
        }
    }

    /// Gives it back (`release`): the timer stops, and what is still held is deleted.
    async fn release(&self) -> Result<(), SemaphoreError> {
        self.stop_refresh();
        if self.held.acquired.load(Ordering::SeqCst) {
            self.held.give_back().await?;
        }
        self.held.acquired.store(false, Ordering::SeqCst);
        Ok(())
    }
}

impl Drop for Holding {
    fn drop(&mut self) {
        self.stop_refresh();
    }
}

/// [`take_uncounted`], each attempt counted with how long it took, `acquired`, `timeout` or
/// `error` (`recordSemaphoreAcquire`).
async fn take(held: Held, tries: Tries) -> Result<Holding, SemaphoreError> {
    let (kind, namespace) = (held.counted_kind(), held.namespace.clone());
    let started = Instant::now();
    let taken = take_uncounted(held, tries).await;
    let outcome = match &taken {
        Ok(_) => SemaphoreOutcome::Acquired,
        Err(SemaphoreError::Timeout { .. }) => SemaphoreOutcome::Timeout,
        Err(_) => SemaphoreOutcome::Error,
    };
    let duration_ms = started.elapsed().as_secs_f64() * 1000.0;
    record_semaphore_acquire(kind, &namespace, outcome, duration_ms);
    taken
}

/// Tries for `held` as redis-semaphore's `acquire` does: a try, then the retry interval,
/// for as long as time and tries are left; once taken, refreshed on a timer.
async fn take_uncounted(held: Held, tries: Tries) -> Result<Holding, SemaphoreError> {
    let end = Instant::now() + Duration::from_millis(tries.acquire_timeout);
    let mut attempt: u32 = 0;
    let mut taken = false;
    while Instant::now() < end && {
        attempt = attempt.saturating_add(1);
        tries.attempts_limit.is_none_or(|limit| attempt <= limit)
    } {
        if held.try_once().await? {
            taken = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(tries.retry_interval)).await;
    }
    if !taken {
        return Err(SemaphoreError::Timeout {
            kind: held.kind,
            key: held.key,
        });
    }
    held.acquired.store(true, Ordering::SeqCst);
    let held = Arc::new(held);
    let refresher = (tries.refresh_interval > 0)
        .then(|| refresh_every(held.clone(), Duration::from_millis(tries.refresh_interval)));
    Ok(Holding {
        held,
        refresher: SyncMutex::new(refresher),
    })
}

/// Refreshes `held` every `interval`, a tick skipped while the last refresh is still out
/// (redis-semaphore's `setInterval` of `_processRefresh`), until a refresh finds it gone.
fn refresh_every(held: Arc<Held>, interval: Duration) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticks = tokio::time::interval_at(Instant::now() + interval, interval);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            ticks.tick().await;
            match held.refresh().await {
                Ok(true) => {}
                Ok(false) => {
                    // One given back on purpose meanwhile is not lost.
                    if held.acquired.swap(false, Ordering::SeqCst) {
                        held.count_lost();
                        let lost = LostLockError {
                            kind: held.kind,
                            key: held.key.clone(),
                        };
                        match &held.on_lock_lost {
                            Some(on_lock_lost) => on_lock_lost(lost),
                            None => tracing::error!("{lost}"),
                        }
                    }
                    return;
                }
                Err(error) => tracing::error!(
                    "The {} {} could not be refreshed: {error}",
                    held.kind,
                    held.key
                ),
            }
        }
    })
}

/// The wait between tries for a taker that gave none (`defaultRetryInterval`): drawn from
/// [`DEFAULT_RETRY_INTERVAL_MIN`] to [`DEFAULT_RETRY_INTERVAL_MAX`], so waiters that started
/// together do not try in step; none for one that tries once, which keeps the library's.
fn drawn_retry_interval(attempts_limit: Option<u32>) -> Option<u64> {
    if attempts_limit == Some(1) {
        return None;
    }
    Some(
        rand::thread_rng()
            .gen_range(ms_of(DEFAULT_RETRY_INTERVAL_MIN)..=ms_of(DEFAULT_RETRY_INTERVAL_MAX)),
    )
}

/// redis-semaphore's refresh interval when none is given: `Math.round(lockTimeout * 0.8)`,
/// in whole numbers (`4x / 5` never ends in a half).
fn default_refresh_interval(lock_timeout: u64) -> u64 {
    lock_timeout.saturating_mul(8).saturating_add(5) / 10
}

/// `duration` in whole milliseconds, as Node's numbers count them.
fn millis(duration: Option<Duration>) -> Option<u64> {
    duration.map(ms_of)
}

/// `duration` in whole milliseconds.
fn ms_of(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// `Date.now()`.
fn now_in_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(ms_of)
        .unwrap_or_default()
}

/// Where locks and permits live.
#[derive(Clone)]
enum Store {
    /// In Valkey, and how long it may take to answer.
    Valkey(Client, Duration),
    InProcess(Arc<InProcessStore>),
}

impl Store {
    /// A lock's try: `SET key identifier PX lockTimeout NX`.
    async fn set_if_absent(
        &self,
        key: &str,
        identifier: &str,
        lock_timeout: u64,
    ) -> Result<bool, SemaphoreError> {
        match self {
            Self::Valkey(client, within) => {
                let px = i64::try_from(lock_timeout).unwrap_or(i64::MAX);
                let setting = client.set(
                    key,
                    identifier,
                    Some(Expiration::PX(px)),
                    Some(SetOptions::NX),
                    false,
                );
                let stored: Option<String> = answered_within(*within, setting).await?;
                Ok(stored.as_deref() == Some("OK"))
            }
            Self::InProcess(store) => Ok(store.set_if_absent(key, identifier, lock_timeout)),
        }
    }

    /// A lock's refresh: `expireIfEqualLua`.
    async fn expire_if_equal(
        &self,
        key: &str,
        identifier: &str,
        lock_timeout: u64,
    ) -> Result<bool, SemaphoreError> {
        match self {
            Self::Valkey(client, within) => Ok(run_script(
                (client, *within),
                EXPIRE_IF_EQUAL_SHA1,
                EXPIRE_IF_EQUAL_LUA,
                key,
                vec![identifier.to_string(), lock_timeout.to_string()],
            )
            .await?
                == 1),
            Self::InProcess(store) => Ok(store.expire_if_equal(key, identifier, lock_timeout)),
        }
    }

    /// A lock given back: `delIfEqualLua`.
    async fn delete_if_equal(&self, key: &str, identifier: &str) -> Result<(), SemaphoreError> {
        match self {
            Self::Valkey(client, within) => {
                run_script(
                    (client, *within),
                    DEL_IF_EQUAL_SHA1,
                    DEL_IF_EQUAL_LUA,
                    key,
                    vec![identifier.to_string()],
                )
                .await?;
            }
            Self::InProcess(store) => store.delete_if_equal(key, identifier),
        }
        Ok(())
    }

    /// A permit's try: the semaphore's `acquireLua` at `now`.
    async fn add_holder(
        &self,
        key: &str,
        limit: u32,
        identifier: &str,
        lock_timeout: u64,
        now: u64,
    ) -> Result<bool, SemaphoreError> {
        match self {
            Self::Valkey(client, within) => Ok(run_script(
                (client, *within),
                PERMIT_ACQUIRE_SHA1,
                PERMIT_ACQUIRE_LUA,
                key,
                permit_arguments(limit, identifier, lock_timeout, now),
            )
            .await?
                == 1),
            Self::InProcess(store) => {
                Ok(store.add_holder(key, limit, identifier, lock_timeout, now))
            }
        }
    }

    /// A permit's refresh: the semaphore's `refreshLua` at `now`.
    async fn renew_holder(
        &self,
        key: &str,
        limit: u32,
        identifier: &str,
        lock_timeout: u64,
        now: u64,
    ) -> Result<bool, SemaphoreError> {
        match self {
            Self::Valkey(client, within) => Ok(run_script(
                (client, *within),
                PERMIT_REFRESH_SHA1,
                PERMIT_REFRESH_LUA,
                key,
                permit_arguments(limit, identifier, lock_timeout, now),
            )
            .await?
                == 1),
            Self::InProcess(store) => Ok(store.renew_holder(key, identifier, lock_timeout, now)),
        }
    }

    /// A permit given back: `ZREM key identifier`.
    async fn remove_holder(&self, key: &str, identifier: &str) -> Result<(), SemaphoreError> {
        match self {
            Self::Valkey(client, within) => {
                let removing = client.custom(
                    CustomCommand::new_static("ZREM", ClusterHash::FirstKey, false),
                    vec![key, identifier],
                );
                let _: i64 = answered_within(*within, removing).await?;
            }
            Self::InProcess(store) => store.remove_holder(key, identifier),
        }
        Ok(())
    }
}

/// The semaphore scripts' `ARGV`, as Node passes them: limit, identifier, lockTimeout, now.
fn permit_arguments(limit: u32, identifier: &str, lock_timeout: u64, now: u64) -> Vec<String> {
    vec![
        limit.to_string(),
        identifier.to_string(),
        lock_timeout.to_string(),
        now.to_string(),
    ]
}

/// Runs `script`, whose SHA1 is `sha1`, on `key` with `args`, as redis-semaphore's
/// `createEval` does: `EVALSHA` first, and `EVAL` when Valkey has not the script yet
/// (`NOSCRIPT`).
async fn run_script(
    (client, limit): (&Client, Duration),
    sha1: &str,
    script: &str,
    key: &str,
    args: Vec<String>,
) -> Result<i64, SemaphoreError> {
    let running = async {
        match client.evalsha(sha1, vec![key], args.clone()).await {
            Err(error) if error.to_string().contains("NOSCRIPT") => {
                client.eval(script, vec![key], args).await
            }
            result => result,
        }
    };
    answered_within(limit, running).await
}

/// What Valkey answers to `asked`, when it does within `limit`.
async fn answered_within<T>(
    limit: Duration,
    asked: impl Future<Output = Result<T, fred::error::Error>>,
) -> Result<T, SemaphoreError> {
    match tokio::time::timeout(limit, asked).await {
        Ok(answer) => Ok(answer?),
        Err(_) => Err(SemaphoreError::Valkey(format!(
            "Valkey did not answer within {} s",
            limit.as_secs_f64()
        ))),
    }
}

/// The locks and pools of a server with no Valkey, as Valkey would hold them.
#[derive(Debug, Default)]
struct InProcessStore {
    keys: SyncMutex<InProcessKeys>,
}

#[derive(Debug, Default)]
struct InProcessKeys {
    /// Each lock's holder, and when the lock runs out.
    locks: HashMap<String, (String, Instant)>,
    /// Each pool's holders, by when each last refreshed its permit (`Date.now()`), and
    /// when the pool runs out.
    pools: HashMap<String, (HashMap<String, u64>, Instant)>,
    /// How many keys the store holds when it next sweeps.
    next_sweep_at: usize,
}

impl InProcessKeys {
    /// Forgets the locks and pools that ran out, when there are enough keys to sweep.
    fn sweep(&mut self, now: Instant) {
        if self.locks.len() + self.pools.len() < self.next_sweep_at {
            return;
        }
        self.locks.retain(|_, (_, expires_at)| now < *expires_at);
        self.pools.retain(|_, (_, expires_at)| now < *expires_at);
        self.next_sweep_at =
            (2 * (self.locks.len() + self.pools.len())).max(IN_PROCESS_SWEEP_FLOOR);
    }

    /// The live holders of the pool `key` at `now`, those that last refreshed before
    /// `expired` taken out (`zremrangebyscore key -inf expired`); `None` when it has none.
    fn live_holders(
        &mut self,
        key: &str,
        now: Instant,
        expired: u64,
    ) -> Option<&mut (HashMap<String, u64>, Instant)> {
        let pool = self.pools.get_mut(key)?;
        if pool.1 <= now {
            pool.0.clear();
        }
        pool.0.retain(|_, refreshed_at| *refreshed_at > expired);
        Some(pool)
    }
}

impl InProcessStore {
    fn set_if_absent(&self, key: &str, identifier: &str, lock_timeout: u64) -> bool {
        let now = Instant::now();
        let mut keys = self.keys.lock();
        if keys
            .locks
            .get(key)
            .is_some_and(|(_, expires_at)| now < *expires_at)
        {
            return false;
        }
        keys.locks.insert(
            key.to_string(),
            (
                identifier.to_string(),
                now + Duration::from_millis(lock_timeout),
            ),
        );
        keys.sweep(now);
        true
    }

    fn expire_if_equal(&self, key: &str, identifier: &str, lock_timeout: u64) -> bool {
        let now = Instant::now();
        let mut keys = self.keys.lock();
        match keys.locks.get_mut(key) {
            Some((holder, expires_at)) if now < *expires_at && holder == identifier => {
                *expires_at = now + Duration::from_millis(lock_timeout);
                true
            }
            _ => false,
        }
    }

    fn delete_if_equal(&self, key: &str, identifier: &str) {
        let now = Instant::now();
        let mut keys = self.keys.lock();
        if keys
            .locks
            .get(key)
            .is_some_and(|(holder, expires_at)| now < *expires_at && holder == identifier)
        {
            keys.locks.remove(key);
        }
    }

    fn add_holder(
        &self,
        key: &str,
        limit: u32,
        identifier: &str,
        lock_timeout: u64,
        now_ms: u64,
    ) -> bool {
        let now = Instant::now();
        let mut keys = self.keys.lock();
        let holders = keys
            .live_holders(key, now, now_ms.saturating_sub(lock_timeout))
            .map_or(0, |(holders, _)| holders.len());
        if holders >= limit as usize {
            return false;
        }
        let pool = keys
            .pools
            .entry(key.to_string())
            .or_insert_with(|| (HashMap::new(), now));
        pool.0.insert(identifier.to_string(), now_ms);
        pool.1 = now + Duration::from_millis(lock_timeout);
        keys.sweep(now);
        true
    }

    fn renew_holder(&self, key: &str, identifier: &str, lock_timeout: u64, now_ms: u64) -> bool {
        let now = Instant::now();
        let mut keys = self.keys.lock();
        match keys.live_holders(key, now, now_ms.saturating_sub(lock_timeout)) {
            Some((holders, expires_at)) if holders.contains_key(identifier) => {
                holders.insert(identifier.to_string(), now_ms);
                *expires_at = now + Duration::from_millis(lock_timeout);
                true
            }
            _ => false,
        }
    }

    fn remove_holder(&self, key: &str, identifier: &str) {
        let mut keys = self.keys.lock();
        if let Some((holders, _)) = keys.pools.get_mut(key) {
            holders.remove(identifier);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A semaphore of a store of its own, which the test reaches into.
    fn private_semaphore() -> (Semaphore, Arc<InProcessStore>) {
        let store = Arc::new(InProcessStore::default());
        (
            Semaphore {
                store: Store::InProcess(store.clone()),
            },
            store,
        )
    }

    /// A callback that counts the losses it is told of, and keeps the last.
    fn counting_callback() -> (
        LockLostCallback,
        Arc<AtomicUsize>,
        Arc<SyncMutex<Option<String>>>,
    ) {
        let count = Arc::new(AtomicUsize::new(0));
        let last = Arc::new(SyncMutex::new(None));
        let (count_seen, last_seen) = (count.clone(), last.clone());
        let callback: LockLostCallback = Arc::new(move |lost: LostLockError| {
            count_seen.fetch_add(1, Ordering::SeqCst);
            *last_seen.lock() = Some(lost.to_string());
        });
        (callback, count, last)
    }

    #[test]
    fn the_waits_are_redis_semaphores_and_semaphore_ts() {
        assert_eq!(default_refresh_interval(5_000), 4_000);
        assert_eq!(default_refresh_interval(3), 2);
        assert_eq!(default_refresh_interval(7), 6);
        assert_eq!(default_refresh_interval(120_000), 96_000);
        assert_eq!(drawn_retry_interval(Some(1)), None);
        for attempts in [None, Some(0), Some(2)] {
            let drawn = drawn_retry_interval(attempts).unwrap_or_default();
            assert!((50..=100).contains(&drawn), "{drawn}");
        }
        assert_eq!(millis(Some(Duration::from_micros(1_500))), Some(1));
        assert_eq!(ms_of(Duration::MAX), u64::MAX);
        assert!(now_in_ms() > 1_700_000_000_000);
        assert_eq!(LockKind::Mutex.to_string(), "mutex");
        assert_eq!(LockKind::Semaphore.to_string(), "semaphore");
    }

    /// The SHA1s are those of redis-semaphore 5.6.1's scripts, as `createEval` hashes them
    /// (printed by Node from the package's own files): one character off and Node's
    /// `EVALSHA` and ours name different scripts.
    #[test]
    fn the_scripts_are_named_by_their_sha1() {
        use sha1::{Digest, Sha1};
        for (script, sha1) in [
            (EXPIRE_IF_EQUAL_LUA, EXPIRE_IF_EQUAL_SHA1),
            (DEL_IF_EQUAL_LUA, DEL_IF_EQUAL_SHA1),
            (PERMIT_ACQUIRE_LUA, PERMIT_ACQUIRE_SHA1),
            (PERMIT_REFRESH_LUA, PERMIT_REFRESH_SHA1),
        ] {
            let digest: String = Sha1::digest(script.as_bytes())
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            assert_eq!(digest, sha1);
        }
    }

    /// A script Valkey has not cached yet - after a restart, say - is sent whole.
    #[tokio::test]
    async fn a_script_valkey_has_not_yet_is_sent_whole() -> TestResult {
        let Some(url) = std::env::var("OU_TEST_VALKEY_URL")
            .ok()
            .filter(|url| !url.trim().is_empty())
        else {
            if std::env::var("OU_TEST_REQUIRE_SERVICES").as_deref() == Ok("1") {
                return Err("OU_TEST_VALKEY_URL is not set and OU_TEST_REQUIRE_SERVICES=1".into());
            }
            return Ok(());
        };
        let valkey = ValkeyCacheBackend::connect(&url).await?;
        let key = format!("ou-cache-test:{}:noscript", Uuid::new_v4());
        // No script has this SHA1: Valkey answers NOSCRIPT, and the script goes with EVAL.
        let answer = run_script(
            (valkey.client(), ANSWERS_WITHIN),
            "0000000000000000000000000000000000000000",
            "return 7",
            &key,
            Vec::new(),
        )
        .await?;
        assert_eq!(answer, 7);
        Ok(())
    }

    #[tokio::test]
    async fn a_lock_found_gone_is_lost_once_and_told() -> TestResult {
        let (semaphore, store) = private_semaphore();
        let (callback, count, last) = counting_callback();
        let lock = semaphore
            .lock(LockRequest {
                refresh_interval: Some(Duration::from_millis(20)),
                on_lock_lost: Some(callback),
                ..LockRequest::new("test", "lost")
            })
            .await?;
        store.keys.lock().locks.remove("mutex:test-lost");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!lock.is_acquired());
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert_eq!(
            last.lock().as_deref(),
            Some("Lost mutex for key mutex:test-lost")
        );
        assert!(!semaphore.keep_lock(&lock).await?);
        // Someone else's lock now: giving back the lost one leaves it.
        let other = semaphore.lock(LockRequest::new("test", "lost")).await?;
        semaphore.release(&lock).await?;
        assert!(semaphore.keep_lock(&other).await?);
        semaphore.release(&other).await?;
        Ok(())
    }

    #[tokio::test]
    async fn a_lost_lock_nobody_listens_for_is_logged() -> TestResult {
        let (semaphore, store) = private_semaphore();
        let lock = semaphore
            .lock(LockRequest {
                refresh_interval: Some(Duration::from_millis(20)),
                ..LockRequest::new("test", "unheard")
            })
            .await?;
        store.keys.lock().locks.clear();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!lock.is_acquired());
        Ok(())
    }

    #[tokio::test]
    async fn a_permit_found_gone_is_lost_once_and_told() -> TestResult {
        let (semaphore, store) = private_semaphore();
        let (callback, count, last) = counting_callback();
        let permit = semaphore
            .acquire_permit(PermitRequest {
                // Refreshed every 40 ms.
                lock_timeout: Some(Duration::from_millis(50)),
                on_lock_lost: Some(callback),
                ..PermitRequest::new("test", "pool", 2)
            })
            .await?;
        store.keys.lock().pools.clear();
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(!permit.is_acquired());
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert_eq!(
            last.lock().as_deref(),
            Some("Lost semaphore for key semaphore:test-pool")
        );
        semaphore.release_permit(&permit).await?;
        Ok(())
    }

    #[tokio::test]
    async fn a_refresh_racing_a_release_is_not_a_loss() -> TestResult {
        let (semaphore, _store) = private_semaphore();
        let (callback, count, _last) = counting_callback();
        let lock = semaphore
            .lock(LockRequest {
                refresh_interval: Some(Duration::from_millis(1_000)),
                on_lock_lost: Some(callback),
                ..LockRequest::new("test", "race")
            })
            .await?;
        // The lock is given back while a refresh is about to find it gone.
        lock.holding.held.acquired.store(false, Ordering::SeqCst);
        let refresher = refresh_every(lock.holding.held.clone(), Duration::from_millis(5));
        semaphore
            .store
            .delete_if_equal(lock.key(), lock.identifier())
            .await?;
        tokio::time::timeout(Duration::from_secs(2), refresher).await??;
        assert_eq!(count.load(Ordering::SeqCst), 0);
        Ok(())
    }

    #[test]
    fn what_ran_out_is_swept_once_there_are_enough_keys() {
        let store = InProcessStore::default();
        // The first key sweeps the store, and sets the floor.
        assert!(store.set_if_absent("mutex:live", "x", 60_000));
        assert_eq!(store.keys.lock().next_sweep_at, IN_PROCESS_SWEEP_FLOOR);
        // Pools that run out as soon as they are taken, up to the floor.
        for n in 1..IN_PROCESS_SWEEP_FLOOR {
            assert!(store.add_holder(&format!("semaphore:{n}"), 1, "x", 0, 1));
        }
        // The sweep at the floor took out what ran out, and kept the live lock.
        let keys = store.keys.lock();
        assert_eq!(keys.locks.len() + keys.pools.len(), 1);
        assert!(keys.locks.contains_key("mutex:live"));
        assert_eq!(keys.next_sweep_at, IN_PROCESS_SWEEP_FLOOR);
    }

    #[test]
    fn an_in_process_pool_takes_holders_out_as_valkeys_script_does() {
        let store = InProcessStore::default();
        // A refresh of a pool that never was finds nothing.
        assert!(!store.renew_holder("semaphore:p", "a", 1_000, 10_000));
        assert!(store.add_holder("semaphore:p", 1, "a", 1_000, 10_000));
        assert!(!store.add_holder("semaphore:p", 1, "b", 1_000, 10_500));
        // `a` last refreshed at 10 000: at 11 000 it is out (a score of now - lockTimeout
        // or less is taken out), and `b` takes its place.
        assert!(store.add_holder("semaphore:p", 1, "b", 1_000, 11_000));
        assert!(!store.renew_holder("semaphore:p", "a", 1_000, 11_000));
        assert!(store.renew_holder("semaphore:p", "b", 1_000, 11_500));
        store.remove_holder("semaphore:p", "b");
        store.remove_holder("semaphore:none", "b");
        assert!(store.add_holder("semaphore:p", 1, "c", 1_000, 11_600));
        // A pool past its own expiry has no holders left.
        store.keys.lock().pools.insert(
            "semaphore:q".to_string(),
            (HashMap::from([("a".to_string(), u64::MAX)]), Instant::now()),
        );
        assert!(!store.renew_holder("semaphore:q", "a", 1_000, 1));
        assert!(store.add_holder("semaphore:q", 1, "b", 1_000, 1));
    }

    #[test]
    fn an_in_process_lock_is_its_holders_alone() {
        let store = InProcessStore::default();
        assert!(store.set_if_absent("mutex:l", "a", 60_000));
        assert!(!store.set_if_absent("mutex:l", "b", 60_000));
        assert!(!store.expire_if_equal("mutex:l", "b", 60_000));
        store.delete_if_equal("mutex:l", "b");
        assert!(store.expire_if_equal("mutex:l", "a", 60_000));
        store.delete_if_equal("mutex:l", "a");
        assert!(!store.expire_if_equal("mutex:l", "a", 60_000));
        // A lock that ran out is free, and its old holder's refresh finds it gone.
        assert!(store.set_if_absent("mutex:m", "a", 0));
        assert!(!store.expire_if_equal("mutex:m", "a", 60_000));
        assert!(store.set_if_absent("mutex:m", "b", 60_000));
    }

    #[test]
    fn requests_and_handles_print_without_their_callbacks() {
        let (callback, _count, _last) = counting_callback();
        let lock = LockRequest {
            on_lock_lost: Some(callback.clone()),
            ..LockRequest::new("ns", "key")
        };
        assert!(format!("{lock:?}").contains("has_on_lock_lost: true"));
        let permit = PermitRequest {
            on_lock_lost: Some(callback),
            ..PermitRequest::new("ns", "key", 3)
        };
        assert!(format!("{permit:?}").contains("limit: 3"));
        assert_eq!(
            format!("{:?}", Semaphore::in_process()),
            "Semaphore { store: \"in-process\" }"
        );
        let error = SemaphoreError::Timeout {
            kind: LockKind::Mutex,
            key: "mutex:ns-key".to_string(),
        };
        assert!(error.is_timeout());
        assert!(!SemaphoreError::Invalid(PERMIT_LIMIT_ERROR.to_string()).is_timeout());
    }
}
