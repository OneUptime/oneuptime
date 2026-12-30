//! Tests for compare-and-set `DistributedLock::extend` and `RenewableLockGuard`
//! (both `LocalCacheBackend`, scripted/mock `DistributedLock` edge cases, and
//! `ValkeyCacheBackend` via an in-process RESP server).

use async_trait::async_trait;
use ou_cache::{
    default_lock_refresh_interval, CacheError, DistributedLock, LocalCacheBackend, LockLease,
    RenewableLockGuard, RenewableLockOptions, ValkeyCacheBackend, EXTEND_LOCK_LUA,
};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::time::timeout;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn default_refresh_interval_matches_redis_semaphore_80_percent() {
    assert_eq!(
        default_lock_refresh_interval(Duration::from_millis(5_000)),
        Duration::from_millis(4_000)
    );
    assert_eq!(
        default_lock_refresh_interval(Duration::from_secs(30)),
        Duration::from_secs(24)
    );
    assert_eq!(
        default_lock_refresh_interval(Duration::from_millis(100)),
        Duration::from_millis(80)
    );
    assert_eq!(
        default_lock_refresh_interval(Duration::from_millis(1)),
        Duration::from_millis(1)
    );
    assert_eq!(
        default_lock_refresh_interval(Duration::ZERO),
        Duration::ZERO
    );
}

#[tokio::test]
async fn local_backend_cas_extend_checks_owner_and_expiry() -> TestResult {
    let backend = LocalCacheBackend::new(100);
    assert!(backend.supports_extend());

    let lease = backend
        .acquire("mutex:recharge-1", Duration::from_millis(90))
        .await?
        .ok_or("expected initial lock")?;

    // Impostor token cannot extend.
    let impostor = LockLease {
        key: lease.key.clone(),
        token: "wrong-token".to_string(),
    };
    assert!(!backend.extend(&impostor, Duration::from_secs(10)).await?);

    // Owner extends partway through initial TTL; lock stays held well past original 90ms.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(backend.extend(&lease, Duration::from_millis(150)).await?);

    tokio::time::sleep(Duration::from_millis(70)).await;
    // Total ~120ms > original 90ms, still locked because we extended at 50ms to 200ms!
    assert!(backend
        .acquire("mutex:recharge-1", Duration::from_secs(1))
        .await?
        .is_none());

    // After explicit release, extend returns false.
    assert!(backend.release(&lease).await?);
    assert!(!backend.extend(&lease, Duration::from_secs(10)).await?);

    // Expired lease cannot be resurrected by extend (even if nobody else acquired it).
    let short = backend
        .acquire("mutex:short", Duration::from_millis(25))
        .await?
        .ok_or("expected short lock")?;
    tokio::time::sleep(Duration::from_millis(45)).await;
    assert!(!backend.extend(&short, Duration::from_secs(10)).await?);
    assert!(!backend.release(&short).await?);
    Ok(())
}

#[tokio::test]
async fn renewable_lock_guard_keeps_lock_alive_past_initial_ttl() -> TestResult {
    let lock: Arc<dyn DistributedLock> = Arc::new(LocalCacheBackend::new(100));
    let key = "mutex:ai-balance-recharge-project-1";
    let ttl = Duration::from_millis(120);

    let guard = RenewableLockGuard::acquire(Arc::clone(&lock), key, ttl)
        .await?
        .ok_or("expected guard")?;
    assert!(guard.is_held());
    assert!(!guard.is_lost());

    // Hold the lock for ~3x its initial TTL (350ms vs 120ms): background 80% refresh
    // (~96ms) keeps extending the lease so no other replica can overlap.
    tokio::time::sleep(Duration::from_millis(350)).await;
    assert!(guard.is_held());
    assert!(!guard.is_lost());
    assert!(lock.acquire(key, ttl).await?.is_none());

    assert!(guard.release().await?);
    // Immediately available once released.
    let next = lock
        .acquire(key, ttl)
        .await?
        .ok_or("lock should be free after release")?;
    assert!(lock.release(&next).await?);
    Ok(())
}

#[tokio::test]
async fn dropped_renewable_lock_guard_stops_refreshing_and_expires() -> TestResult {
    let lock: Arc<dyn DistributedLock> = Arc::new(LocalCacheBackend::new(100));
    let key = "mutex:abandoned-lock";
    let ttl = Duration::from_millis(80);

    let guard = RenewableLockGuard::acquire(Arc::clone(&lock), key, ttl)
        .await?
        .ok_or("expected guard")?;
    // Drop without calling release(): refresher must abort so the lock expires after TTL.
    drop(guard);

    tokio::time::sleep(Duration::from_millis(140)).await;
    let reacquired = lock
        .acquire(key, Duration::from_secs(1))
        .await?
        .ok_or("dropped lock should have expired")?;
    assert!(lock.release(&reacquired).await?);
    Ok(())
}

#[tokio::test]
async fn renewable_lock_guard_detects_lost_lock_and_notifies_once() -> TestResult {
    let lock: Arc<dyn DistributedLock> = Arc::new(LocalCacheBackend::new(100));
    let key = "mutex:stolen-lock";
    let ttl = Duration::from_millis(150);

    let lost_count = Arc::new(AtomicUsize::new(0));
    let lost_count_cb = Arc::clone(&lost_count);
    let options = RenewableLockOptions {
        refresh_interval: Some(Duration::from_millis(40)),
        on_lock_lost: Some(Arc::new(move |_| {
            lost_count_cb.fetch_add(1, Ordering::SeqCst);
        })),
    };

    let guard = RenewableLockGuard::acquire_with_options(Arc::clone(&lock), key, ttl, options)
        .await?
        .ok_or("expected guard")?;
    let stolen_lease = guard.lease().cloned().ok_or("expected lease")?;

    // Externally delete the lock behind the guard's back.
    assert!(lock.release(&stolen_lease).await?);

    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(guard.is_lost());
    assert!(!guard.is_held());
    assert_eq!(lost_count.load(Ordering::SeqCst), 1);
    assert!(!guard.extend_now().await?);
    assert!(!guard.release().await?);
    Ok(())
}

#[tokio::test]
async fn renewable_lock_guard_acquire_with_retry_waits_and_times_out() -> TestResult {
    let lock: Arc<dyn DistributedLock> = Arc::new(LocalCacheBackend::new(100));
    let key = "mutex:MonitorStatusTimeline.create-m1";
    let ttl = Duration::from_millis(100);

    // Holder keeps lock renewed past 150ms; short waiter times out without overlapping.
    let holder = RenewableLockGuard::acquire(Arc::clone(&lock), key, ttl)
        .await?
        .ok_or("holder gets lock")?;
    let timed_out = RenewableLockGuard::acquire_with_retry(
        Arc::clone(&lock),
        key,
        ttl,
        Duration::from_millis(160),
        RenewableLockOptions::default(),
    )
    .await?;
    assert!(timed_out.is_none());
    assert!(holder.is_held());

    // Now spawn a waiter and release holder after 80ms: waiter acquires cleanly.
    let lock_for_waiter = Arc::clone(&lock);
    let waiter = tokio::spawn(async move {
        RenewableLockGuard::acquire_with_retry(
            lock_for_waiter,
            key,
            ttl,
            Duration::from_secs(2),
            RenewableLockOptions::default(),
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(holder.release().await?);

    let acquired = timeout(Duration::from_secs(2), waiter)
        .await???
        .ok_or("waiter should acquire once released")?;
    assert!(acquired.is_held());
    assert!(acquired.release().await?);
    Ok(())
}

#[tokio::test]
async fn manual_extend_now_and_zero_refresh_interval() -> TestResult {
    let lock: Arc<dyn DistributedLock> = Arc::new(LocalCacheBackend::new(100));
    let key = "mutex:manual-extend";
    let ttl = Duration::from_millis(80);

    let options = RenewableLockOptions {
        refresh_interval: Some(Duration::ZERO),
        on_lock_lost: None,
    };
    let guard = RenewableLockGuard::acquire_with_options(Arc::clone(&lock), key, ttl, options)
        .await?
        .ok_or("expected guard")?;

    tokio::time::sleep(Duration::from_millis(45)).await;
    assert!(guard.extend_now().await?);
    tokio::time::sleep(Duration::from_millis(50)).await;
    // Still held at 95ms because extend_now() refreshed at 45ms.
    assert!(lock.acquire(key, ttl).await?.is_none());

    // Without another extend_now, it expires and extend_now detects loss.
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(!guard.extend_now().await?);
    assert!(guard.is_lost());
    assert!(!guard.is_held());
    Ok(())
}

/// Custom backend that returns a transient backend error on the first `extend`
/// and succeeds on subsequent ticks, verifying transient errors do not falsely
/// mark the lease lost.
struct FlakyExtendLock {
    inner: LocalCacheBackend,
    extend_calls: AtomicUsize,
}

#[async_trait]
impl DistributedLock for FlakyExtendLock {
    async fn acquire(&self, key: &str, ttl: Duration) -> Result<Option<LockLease>, CacheError> {
        self.inner.acquire(key, ttl).await
    }

    async fn release(&self, lease: &LockLease) -> Result<bool, CacheError> {
        self.inner.release(lease).await
    }

    async fn extend(&self, lease: &LockLease, ttl: Duration) -> Result<bool, CacheError> {
        let call = self.extend_calls.fetch_add(1, Ordering::SeqCst);
        if call == 0 {
            return Err(CacheError::Backend("transient valkey blip".to_string()));
        }
        self.inner.extend(lease, ttl).await
    }

    fn supports_extend(&self) -> bool {
        true
    }
}

#[tokio::test]
async fn transient_extend_error_retries_without_marking_lost() -> TestResult {
    let flaky = Arc::new(FlakyExtendLock {
        inner: LocalCacheBackend::new(100),
        extend_calls: AtomicUsize::new(0),
    });
    let lock: Arc<dyn DistributedLock> = flaky.clone();
    let options = RenewableLockOptions {
        refresh_interval: Some(Duration::from_millis(40)),
        on_lock_lost: None,
    };
    let guard = RenewableLockGuard::acquire_with_options(
        Arc::clone(&lock),
        "mutex:flaky",
        Duration::from_millis(160),
        options,
    )
    .await?
    .ok_or("expected guard")?;

    // Wait for >= 3 refresh ticks (first errors, second & third succeed past initial 160ms TTL).
    tokio::time::sleep(Duration::from_millis(220)).await;
    assert!(flaky.extend_calls.load(Ordering::SeqCst) >= 2);
    assert!(guard.is_held());
    assert!(!guard.is_lost());
    assert!(guard.release().await?);
    Ok(())
}

/// Verifies `ValkeyCacheBackend::extend` executes `EXTEND_LOCK_LUA` via `EVAL`
/// and `RenewableLockGuard` drives it on a Valkey backend.
#[tokio::test]
async fn valkey_backend_extend_runs_cas_lua_script() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let evals: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let evals_clone = Arc::clone(&evals);
    let stored_token: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let stored_clone = Arc::clone(&stored_token);

    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let evals = Arc::clone(&evals_clone);
            let stored = Arc::clone(&stored_clone);
            tokio::spawn(async move {
                let (read_half, mut write_half) = tokio::io::split(stream);
                let mut reader = BufReader::new(read_half);
                loop {
                    let mut line = String::new();
                    let Ok(n) = reader.read_line(&mut line).await else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    let Some(count_str) = line.trim_end_matches(['\r', '\n']).strip_prefix('*')
                    else {
                        break;
                    };
                    let Ok(count) = count_str.parse::<usize>() else {
                        break;
                    };
                    let mut cmd = Vec::with_capacity(count);
                    for _ in 0..count {
                        let mut hdr = String::new();
                        if reader.read_line(&mut hdr).await.unwrap_or(0) == 0 {
                            return;
                        }
                        let Ok(len) = hdr
                            .trim_end_matches(['\r', '\n'])
                            .trim_start_matches('$')
                            .parse::<usize>()
                        else {
                            return;
                        };
                        let mut buf = vec![0_u8; len + 2];
                        if reader.read_exact(&mut buf).await.is_err() {
                            return;
                        }
                        buf.truncate(len);
                        cmd.push(String::from_utf8_lossy(&buf).into_owned());
                    }
                    let verb = cmd
                        .first()
                        .map(|s| s.to_ascii_uppercase())
                        .unwrap_or_default();
                    let reply = match verb.as_str() {
                        "CLIENT" | "QUIT" => "+OK\r\n".to_string(),
                        "PING" => "+PONG\r\n".to_string(),
                        "INFO" => {
                            let body = "# Server\r\nredis_version:7.2.4\r\n";
                            format!("${}\r\n{body}\r\n", body.len())
                        }
                        "SET" => {
                            let mut guard = stored.lock();
                            if guard.is_none() {
                                *guard = cmd.get(2).cloned();
                                "+OK\r\n".to_string()
                            } else {
                                "$-1\r\n".to_string()
                            }
                        }
                        "EVAL" => {
                            evals.lock().push(cmd.clone());
                            let script = cmd.get(1).map(String::as_str).unwrap_or_default();
                            let token = cmd.get(4).map(String::as_str);
                            let mut guard = stored.lock();
                            let matches_owner =
                                guard.as_deref().is_some() && guard.as_deref() == token;
                            if script == EXTEND_LOCK_LUA {
                                if matches_owner {
                                    ":1\r\n".to_string()
                                } else {
                                    ":0\r\n".to_string()
                                }
                            } else if matches_owner {
                                *guard = None;
                                ":1\r\n".to_string()
                            } else {
                                ":0\r\n".to_string()
                            }
                        }
                        _ => "-ERR unexpected\r\n".to_string(),
                    };
                    if write_half.write_all(reply.as_bytes()).await.is_err() {
                        break;
                    }
                }
            });
        }
    });

    let backend = timeout(
        Duration::from_secs(10),
        ValkeyCacheBackend::connect(&format!("redis://127.0.0.1:{port}")),
    )
    .await??;
    assert!(backend.supports_extend());
    let lock: Arc<dyn DistributedLock> = Arc::new(backend);

    let options = RenewableLockOptions {
        refresh_interval: Some(Duration::from_millis(40)),
        on_lock_lost: None,
    };
    let guard = RenewableLockGuard::acquire_with_options(
        Arc::clone(&lock),
        "mutex:recharge-valkey",
        Duration::from_millis(200),
        options,
    )
    .await?
    .ok_or("expected guard")?;
    let expected_token = guard.lease().ok_or("lease")?.token.clone();

    // Let background refresher fire at least once.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(guard.is_held());
    assert!(!guard.is_lost());

    // Wrong token fails extend.
    let impostor = LockLease {
        key: "mutex:recharge-valkey".to_string(),
        token: "not-owner".to_string(),
    };
    assert!(!lock.extend(&impostor, Duration::from_millis(200)).await?);

    assert!(guard.release().await?);

    let recorded = evals.lock();
    let extend_calls: Vec<_> = recorded
        .iter()
        .filter(|cmd| cmd.get(1).map(String::as_str) == Some(EXTEND_LOCK_LUA))
        .collect();
    assert!(extend_calls.len() >= 2);
    assert_eq!(
        extend_calls[0],
        &vec![
            "EVAL".to_string(),
            EXTEND_LOCK_LUA.to_string(),
            "1".to_string(),
            "mutex:recharge-valkey".to_string(),
            expected_token,
            "200".to_string(),
        ]
    );
    Ok(())
}
