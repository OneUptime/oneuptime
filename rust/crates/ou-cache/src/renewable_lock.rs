//! Background lease renewal over [`DistributedLock::extend`], matching Node's
//! `redis-semaphore` refresh timer (80% of `lock_timeout` by default).
//!
//! Long-running lock holders (such as AI credit recharges or monitor status
//! transitions) wrap an acquired [`LockLease`] in [`RenewableLockGuard`] so
//! that work exceeding the initial TTL keeps the lock alive without overlapping
//! another replica. Dropping the guard stops the refresh timer immediately so
//! an abandoned lock still expires after its TTL.

use crate::{CacheError, DistributedLock, LockLease};
use parking_lot::Mutex;
use rand::Rng;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinHandle;
use tokio::time::{Instant, MissedTickBehavior};

/// Shortest jittered wait between acquisition retries (matching `redis-semaphore`).
const RETRY_INTERVAL_MIN_MS: u64 = 50;

/// Longest jittered wait between acquisition retries (matching `redis-semaphore`).
const RETRY_INTERVAL_MAX_MS: u64 = 100;

/// Callback invoked once when a background refresh detects that a held lease
/// expired, was evicted, or was stolen by another holder.
pub type LockLostHandler = Arc<dyn Fn(&LockLease) + Send + Sync>;

/// Computes the default refresh interval for a lock of duration `ttl`:
/// `Math.round(ttl_ms * 0.8)` (matching `redis-semaphore`'s `refreshInterval`),
/// clamped to at least 1 ms for any non-zero `ttl`.
pub fn default_lock_refresh_interval(ttl: Duration) -> Duration {
    if ttl.is_zero() {
        return Duration::ZERO;
    }
    let ttl_ms = u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX);
    let refresh_ms = ttl_ms
        .saturating_mul(8)
        .saturating_add(5)
        .saturating_div(10)
        .max(1);
    Duration::from_millis(refresh_ms)
}

/// Tuning options for [`RenewableLockGuard`].
#[derive(Clone, Default)]
pub struct RenewableLockOptions {
    /// How often the held lease is extended. `None` uses
    /// [`default_lock_refresh_interval`] (80% of `ttl`); `Some(Duration::ZERO)`
    /// disables background renewal.
    pub refresh_interval: Option<Duration>,
    /// Optional callback invoked once if a refresh discovers the lease was lost.
    /// When `None`, the loss is logged with `tracing::error!`.
    pub on_lock_lost: Option<LockLostHandler>,
}

impl fmt::Debug for RenewableLockOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RenewableLockOptions")
            .field("refresh_interval", &self.refresh_interval)
            .field("has_on_lock_lost", &self.on_lock_lost.is_some())
            .finish()
    }
}

/// An acquired [`LockLease`] kept alive by a background compare-and-set
/// [`DistributedLock::extend`] timer until explicitly released or dropped.
pub struct RenewableLockGuard {
    lock: Arc<dyn DistributedLock>,
    lease: Option<LockLease>,
    ttl: Duration,
    held: Arc<AtomicBool>,
    lost: Arc<AtomicBool>,
    refresher: Mutex<Option<JoinHandle<()>>>,
}

impl fmt::Debug for RenewableLockGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RenewableLockGuard")
            .field("key", &self.lease.as_ref().map(|l| l.key.as_str()))
            .field("ttl", &self.ttl)
            .field("held", &self.is_held())
            .field("lost", &self.is_lost())
            .finish()
    }
}

impl RenewableLockGuard {
    /// Wraps an already-acquired `lease` and begins extending it every 80% of
    /// `ttl` whenever `lock.supports_extend()` is true.
    pub fn start(lock: Arc<dyn DistributedLock>, lease: LockLease, ttl: Duration) -> Self {
        Self::start_with_options(lock, lease, ttl, RenewableLockOptions::default())
    }

    /// Wraps an already-acquired `lease` with custom renewal options.
    pub fn start_with_options(
        lock: Arc<dyn DistributedLock>,
        lease: LockLease,
        ttl: Duration,
        options: RenewableLockOptions,
    ) -> Self {
        let held = Arc::new(AtomicBool::new(true));
        let lost = Arc::new(AtomicBool::new(false));
        let interval = options
            .refresh_interval
            .unwrap_or_else(|| default_lock_refresh_interval(ttl));

        let refresher = if lock.supports_extend() && !interval.is_zero() {
            let lock_clone = Arc::clone(&lock);
            let lease_clone = lease.clone();
            let held_clone = Arc::clone(&held);
            let lost_clone = Arc::clone(&lost);
            let on_lock_lost = options.on_lock_lost;
            Some(tokio::spawn(async move {
                let mut ticks = tokio::time::interval_at(Instant::now() + interval, interval);
                ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
                loop {
                    ticks.tick().await;
                    if !held_clone.load(Ordering::SeqCst) {
                        return;
                    }
                    match lock_clone.extend(&lease_clone, ttl).await {
                        Ok(true) => {}
                        Ok(false) => {
                            if held_clone.swap(false, Ordering::SeqCst) {
                                lost_clone.store(true, Ordering::SeqCst);
                                match &on_lock_lost {
                                    Some(handler) => handler(&lease_clone),
                                    None => tracing::error!(
                                        key = %lease_clone.key,
                                        "distributed lock lease was lost before refresh"
                                    ),
                                }
                            }
                            return;
                        }
                        Err(err) => {
                            // Transient backend failure: log and retry on the next tick,
                            // matching redis-semaphore's refresh behavior.
                            tracing::error!(
                                key = %lease_clone.key,
                                error = %err,
                                "distributed lock lease refresh failed"
                            );
                        }
                    }
                }
            }))
        } else {
            None
        };

        Self {
            lock,
            lease: Some(lease),
            ttl,
            held,
            lost,
            refresher: Mutex::new(refresher),
        }
    }

    /// Makes one attempt to acquire `key` for `ttl` and wraps the lease in a
    /// renewing guard using the default 80% refresh interval.
    pub async fn acquire(
        lock: Arc<dyn DistributedLock>,
        key: &str,
        ttl: Duration,
    ) -> Result<Option<Self>, CacheError> {
        Self::acquire_with_options(lock, key, ttl, RenewableLockOptions::default()).await
    }

    /// Makes one attempt to acquire `key` for `ttl` and wraps the lease in a
    /// renewing guard with custom `options`.
    pub async fn acquire_with_options(
        lock: Arc<dyn DistributedLock>,
        key: &str,
        ttl: Duration,
        options: RenewableLockOptions,
    ) -> Result<Option<Self>, CacheError> {
        let Some(lease) = lock.acquire(key, ttl).await? else {
            return Ok(None);
        };
        Ok(Some(Self::start_with_options(lock, lease, ttl, options)))
    }

    /// Repeatedly tries to acquire `key` for `ttl` (sleeping a jittered
    /// 50–100 ms between tries, matching `redis-semaphore`) until acquired or
    /// `acquire_timeout` elapses, returning a renewing guard on success.
    pub async fn acquire_with_retry(
        lock: Arc<dyn DistributedLock>,
        key: &str,
        ttl: Duration,
        acquire_timeout: Duration,
        options: RenewableLockOptions,
    ) -> Result<Option<Self>, CacheError> {
        let deadline = Instant::now() + acquire_timeout;
        loop {
            if let Some(lease) = lock.acquire(key, ttl).await? {
                return Ok(Some(Self::start_with_options(lock, lease, ttl, options)));
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
            let wait_ms =
                rand::thread_rng().gen_range(RETRY_INTERVAL_MIN_MS..=RETRY_INTERVAL_MAX_MS);
            let remaining = deadline.saturating_duration_since(Instant::now());
            tokio::time::sleep(Duration::from_millis(wait_ms).min(remaining)).await;
        }
    }

    /// The underlying [`LockLease`], while not yet released.
    pub fn lease(&self) -> Option<&LockLease> {
        self.lease.as_ref()
    }

    /// Whether the lock is still considered held (`false` after release or loss).
    pub fn is_held(&self) -> bool {
        self.held.load(Ordering::SeqCst)
    }

    /// Whether a refresh discovered that the lock expired or was stolen while held.
    pub fn is_lost(&self) -> bool {
        self.lost.load(Ordering::SeqCst)
    }

    /// Explicitly extends the held lease for another `ttl` from now
    /// (compare-and-set). Returns `Ok(false)` without contacting the backend
    /// once released or already known lost.
    pub async fn extend_now(&self) -> Result<bool, CacheError> {
        if !self.is_held() {
            return Ok(false);
        }
        let Some(lease) = &self.lease else {
            return Ok(false);
        };
        let extended = self.lock.extend(lease, self.ttl).await?;
        if !extended && self.held.swap(false, Ordering::SeqCst) {
            self.lost.store(true, Ordering::SeqCst);
            self.stop_refresh();
        }
        Ok(extended)
    }

    /// Stops the background renewal task and releases the lease if still owned.
    pub async fn release(mut self) -> Result<bool, CacheError> {
        self.held.store(false, Ordering::SeqCst);
        self.stop_refresh();
        let Some(lease) = self.lease.take() else {
            return Ok(false);
        };
        self.lock.release(&lease).await
    }

    fn stop_refresh(&self) {
        if let Some(handle) = self.refresher.lock().take() {
            handle.abort();
        }
    }
}

impl Drop for RenewableLockGuard {
    fn drop(&mut self) {
        self.held.store(false, Ordering::SeqCst);
        self.stop_refresh();
    }
}
