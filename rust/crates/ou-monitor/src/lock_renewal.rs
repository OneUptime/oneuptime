//! Background lease renewal for per-monitor evaluation locks, matching Node's
//! `MonitorEvaluationLock` (`MONITOR_EVALUATION_LOCK_TIMEOUT_MS = 5000`,
//! `MONITOR_EVALUATION_LOCK_REFRESH_INTERVAL_MS = 1000`).
//!
//! While an evaluation runs, [`EvaluationLockGuard`] spawns a lightweight tokio
//! task that atomically re-asserts the lock's TTL in Valkey every refresh
//! interval using a compare-and-expire Lua script (`GET == token -> PEXPIRE`).
//! If the lock is ever lost (Valkey restart, eviction, or stall past TTL), the
//! guard marks it lost and [`EvaluationLockGuard::ensure_held`] refuses any
//! further writes with [`MONITOR_EVALUATION_LOCK_LOST_MESSAGE`].

use async_trait::async_trait;
use fred::prelude::{Client, ClientLike, LuaInterface};
use ou_cache::{DistributedLock, LockLease};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinHandle;

/// Default refresh interval for the per-monitor evaluation lock (1 second,
/// matching Node's `MONITOR_EVALUATION_LOCK_REFRESH_INTERVAL_MS`).
pub const EVALUATION_LOCK_REFRESH_INTERVAL: Duration = Duration::from_millis(1000);

/// Error message returned when an evaluation loses its lock mid-flight
/// (matching Node's `MONITOR_EVALUATION_LOCK_LOST_MESSAGE`).
pub const MONITOR_EVALUATION_LOCK_LOST_MESSAGE: &str = "This monitor's evaluation lost its lock part way through, so it was stopped before writing anything more. It is run again from the start.";

/// Atomic compare-and-expire Lua script: extends `KEYS[1]` to `ARGV[2]` ms only
/// if its value still equals owner token `ARGV[1]`.
const RENEW_LOCK_LUA: &str = r#"
if redis.call("GET", KEYS[1]) == ARGV[1] then
  return redis.call("PEXPIRE", KEYS[1], ARGV[2])
else
  return 0
end
"#;

/// Pluggable backend capable of atomically renewing an acquired [`LockLease`].
#[async_trait]
pub trait LockLeaseRenewer: Send + Sync + fmt::Debug {
    /// Atomically extends `lease` to `ttl` if the stored owner token still matches.
    /// Returns `Ok(true)` if extended, `Ok(false)` if the lock is no longer held.
    async fn renew(&self, lease: &LockLease, ttl: Duration) -> Result<bool, String>;
}

/// Valkey implementation of [`LockLeaseRenewer`] using an atomic Lua `GET` + `PEXPIRE`.
#[derive(Clone)]
pub struct ValkeyLockRenewer {
    client: Client,
}

impl fmt::Debug for ValkeyLockRenewer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ValkeyLockRenewer")
            .field("connected", &self.client.is_connected())
            .finish()
    }
}

impl ValkeyLockRenewer {
    /// Creates a Valkey lease renewer backed by `client`.
    pub fn new(client: Client) -> Self {
        Self { client }
    }
}

#[async_trait]
impl LockLeaseRenewer for ValkeyLockRenewer {
    async fn renew(&self, lease: &LockLease, ttl: Duration) -> Result<bool, String> {
        if !self.client.is_connected() {
            return Err("Valkey is not connected".to_string());
        }
        let ttl_ms = ttl.as_millis().clamp(1, i64::MAX as u128).to_string();
        let renewed: i64 = self
            .client
            .eval(
                RENEW_LOCK_LUA,
                vec![lease.key.as_str()],
                vec![lease.token.as_str(), ttl_ms.as_str()],
            )
            .await
            .map_err(|err| err.to_string())?;
        Ok(renewed == 1)
    }
}

/// [`LockLeaseRenewer`] backed by any [`DistributedLock`] that supports
/// compare-and-set lease extension ([`DistributedLock::extend`]), covering
/// both Valkey (`ValkeyCacheBackend`) and single-node (`LocalCacheBackend`).
#[derive(Clone)]
pub struct DistributedLockRenewer {
    lock: Arc<dyn DistributedLock>,
}

impl fmt::Debug for DistributedLockRenewer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DistributedLockRenewer")
            .field("supports_extend", &self.lock.supports_extend())
            .finish()
    }
}

impl DistributedLockRenewer {
    /// Creates a lease renewer backed by `lock`.
    pub fn new(lock: Arc<dyn DistributedLock>) -> Self {
        Self { lock }
    }
}

#[async_trait]
impl LockLeaseRenewer for DistributedLockRenewer {
    async fn renew(&self, lease: &LockLease, ttl: Duration) -> Result<bool, String> {
        self.lock
            .extend(lease, ttl)
            .await
            .map_err(|err| err.to_string())
    }
}

/// Active evaluation lock guard with optional background lease renewal.
pub struct EvaluationLockGuard {
    lock: Arc<dyn DistributedLock>,
    lease: Option<LockLease>,
    lost: Arc<AtomicBool>,
    task: Option<JoinHandle<()>>,
}

impl fmt::Debug for EvaluationLockGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EvaluationLockGuard")
            .field("held", &self.lease.is_some())
            .field("lost", &self.is_lost())
            .finish()
    }
}

impl EvaluationLockGuard {
    /// Wraps an already-acquired `lease` and spawns a background renewal task
    /// ticking every `refresh_interval` whenever `renewer` is `Some`.
    pub fn start(
        lock: Arc<dyn DistributedLock>,
        lease: LockLease,
        ttl: Duration,
        refresh_interval: Duration,
        renewer: Option<Arc<dyn LockLeaseRenewer>>,
    ) -> Self {
        let lost = Arc::new(AtomicBool::new(false));
        let task = renewer.map(|renewer| {
            let lease_clone = lease.clone();
            let lost_clone = Arc::clone(&lost);
            tokio::spawn(async move {
                let interval_dur = refresh_interval.max(Duration::from_millis(50));
                let mut ticker = tokio::time::interval(interval_dur);
                // First tick fires immediately; skip it since the lock was just acquired.
                ticker.tick().await;
                loop {
                    ticker.tick().await;
                    match renewer.renew(&lease_clone, ttl).await {
                        Ok(true) => {}
                        Ok(false) => {
                            lost_clone.store(true, Ordering::SeqCst);
                            tracing::error!(
                                key = %lease_clone.key,
                                "monitor evaluation lock expired or was stolen before refresh"
                            );
                            break;
                        }
                        Err(err) => {
                            lost_clone.store(true, Ordering::SeqCst);
                            tracing::error!(
                                key = %lease_clone.key,
                                error = %err,
                                "monitor evaluation lock refresh failed"
                            );
                            break;
                        }
                    }
                }
            })
        });

        Self {
            lock,
            lease: Some(lease),
            lost,
            task,
        }
    }

    /// Returns `true` if the background renewer detected that the lock was lost.
    pub fn is_lost(&self) -> bool {
        self.lost.load(Ordering::SeqCst)
    }

    /// Verifies that the lock is still held before performing a state-mutating write.
    pub fn ensure_held(&self) -> Result<(), &'static str> {
        if self.is_lost() {
            Err(MONITOR_EVALUATION_LOCK_LOST_MESSAGE)
        } else {
            Ok(())
        }
    }

    /// Stops the background renewer and releases the lock.
    pub async fn release(mut self) {
        if let Some(handle) = self.task.take() {
            handle.abort();
        }
        if let Some(lease) = self.lease.take() {
            if let Err(err) = self.lock.release(&lease).await {
                tracing::warn!(
                    key = %lease.key,
                    error = %err,
                    "monitor evaluation lock could not be released"
                );
            }
        }
    }
}

impl Drop for EvaluationLockGuard {
    fn drop(&mut self) {
        if let Some(handle) = self.task.take() {
            handle.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::LocalCacheBackend;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn distributed_lock_renewer_keeps_monitor_lock_alive_past_ttl_without_overlap(
    ) -> TestResult {
        let lock: Arc<dyn DistributedLock> = Arc::new(LocalCacheBackend::new(100));
        let key = "mutex:MonitorStatusTimeline.create-test-monitor";
        let ttl = Duration::from_millis(150);

        let lease = lock
            .acquire(key, ttl)
            .await?
            .ok_or("acquire initial lock")?;
        let renewer: Arc<dyn LockLeaseRenewer> =
            Arc::new(DistributedLockRenewer::new(Arc::clone(&lock)));
        let guard = EvaluationLockGuard::start(
            Arc::clone(&lock),
            lease,
            ttl,
            Duration::from_millis(50),
            Some(renewer),
        );

        // Hold for ~350ms (> 2x the 150ms TTL): no overlapping acquire is allowed.
        tokio::time::sleep(Duration::from_millis(350)).await;
        assert!(!guard.is_lost());
        assert!(guard.ensure_held().is_ok());
        assert!(lock.acquire(key, ttl).await?.is_none());

        guard.release().await;
        let next = lock
            .acquire(key, ttl)
            .await?
            .ok_or("lock should be free after release")?;
        assert!(lock.release(&next).await?);
        Ok(())
    }

    #[tokio::test]
    async fn distributed_lock_renewer_detects_lost_lock() -> TestResult {
        let lock: Arc<dyn DistributedLock> = Arc::new(LocalCacheBackend::new(100));
        let key = "mutex:MonitorStatusTimeline.create-lost-monitor";
        let ttl = Duration::from_millis(150);

        let lease = lock
            .acquire(key, ttl)
            .await?
            .ok_or("acquire initial lock")?;
        let stolen = lease.clone();
        let renewer: Arc<dyn LockLeaseRenewer> =
            Arc::new(DistributedLockRenewer::new(Arc::clone(&lock)));
        let guard = EvaluationLockGuard::start(
            Arc::clone(&lock),
            lease,
            ttl,
            Duration::from_millis(50),
            Some(renewer),
        );

        // Release behind the guard's back to simulate eviction/theft.
        assert!(lock.release(&stolen).await?);
        tokio::time::sleep(Duration::from_millis(140)).await;

        assert!(guard.is_lost());
        assert_eq!(
            guard.ensure_held(),
            Err(MONITOR_EVALUATION_LOCK_LOST_MESSAGE)
        );
        guard.release().await;
        Ok(())
    }

    #[tokio::test]
    async fn debug_formatting_and_renewer_error_path_mark_lock_lost() -> TestResult {
        #[derive(Debug)]
        struct ErrorRenewer;
        #[async_trait]
        impl LockLeaseRenewer for ErrorRenewer {
            async fn renew(&self, _lease: &LockLease, _ttl: Duration) -> Result<bool, String> {
                Err("redis down".to_string())
            }
        }

        let lock: Arc<dyn DistributedLock> = Arc::new(LocalCacheBackend::new(100));
        let dist = DistributedLockRenewer::new(Arc::clone(&lock));
        let _ = format!("{dist:?}");
        if let Ok(cfg) = fred::prelude::Config::from_url("redis://127.0.0.1:1") {
            let vk = ValkeyLockRenewer::new(fred::clients::Client::new(cfg, None, None, None));
            let _ = format!("{vk:?}");
        }
        let lease = lock
            .acquire("mutex:err-test", Duration::from_millis(200))
            .await?
            .ok_or("acquire")?;
        let guard = EvaluationLockGuard::start(
            Arc::clone(&lock),
            lease,
            Duration::from_millis(200),
            Duration::from_millis(30),
            Some(Arc::new(ErrorRenewer)),
        );
        let _ = format!("{guard:?}");
        tokio::time::sleep(Duration::from_millis(90)).await;
        assert!(guard.is_lost());
        guard.release().await;
        Ok(())
    }
}
