//! The lock a monitor's status changes take, one at a time, as Node's
//! `MonitorStatusTimelineService` takes it (`Semaphore.lock`, a
//! redis-semaphore `Mutex`): the key `mutex:MonitorStatusTimeline.create-`
//! and the monitor's ID, held five seconds at most, waited for ten. In
//! Valkey it is one key, so this release and Node's take turns on a monitor.

use async_trait::async_trait;
use fred::prelude::{Builder, ClientLike, Config, Expiration, KeysInterface, SetOptions};
use ou_base_api::InMemoryAuthResolver;
use ou_cache::{CacheError, DistributedLock, LocalCacheBackend, LockLease, ValkeyCacheBackend};
use ou_domain_core::monitors_probes::{
    monitor_status_lock_key, MonitorStatusTimelineEngine, RecordMonitorStatusInput,
    MONITOR_STATUS_LOCK_TTL, MONITOR_STATUS_LOCK_WAIT, MONITOR_STATUS_TIMELINE_LOCK_ERROR_MESSAGE,
};
use ou_domain_core::{
    CoreDomainConfig, CoreDomainState, DomainError, InMemoryCoreStore, MonitorRecord,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const MONITOR: &str = "40000000-0000-4000-8000-0000000000a1";
const UP: &str = "5a000000-0000-4000-8000-0000000000a1";

/// A state over a memory store holding monitor `monitor`, taking its monitor
/// locks from `locks`.
fn state_with(locks: Arc<dyn DistributedLock>, monitor: &str) -> CoreDomainState {
    let store = Arc::new(InMemoryCoreStore::new());
    store.insert_monitor(MonitorRecord {
        id: monitor.to_string(),
        project_id: PROJECT.to_string(),
        name: "Checkout API".to_string(),
        monitor_type: "API".to_string(),
        current_monitor_status_id: UP.to_string(),
        is_active: true,
        ..MonitorRecord::default()
    });
    let mut state = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        Arc::new(InMemoryAuthResolver::new("monitor-lock-secret")),
        store,
    );
    state.monitor_locks = locks;
    state
}

/// Monitor `monitor` is up.
fn up(monitor: &str) -> RecordMonitorStatusInput {
    RecordMonitorStatusInput {
        project_id: PROJECT.to_string(),
        monitor_id: monitor.to_string(),
        monitor_status_id: UP.to_string(),
        is_operational: true,
        starts_at_ms: 1_767_225_600_000,
        ..RecordMonitorStatusInput::default()
    }
}

fn refused_for_the_lock<T>(result: Result<T, DomainError>) -> bool {
    matches!(result, Err(DomainError::Internal(m)) if m == MONITOR_STATUS_TIMELINE_LOCK_ERROR_MESSAGE)
}

/// A lock someone else holds for its first `busy` asks, and that is taken
/// after; or one its backend cannot take, or cannot give back.
#[derive(Debug, Default)]
struct ScriptedLock {
    busy: usize,
    asked: AtomicUsize,
    cannot_take: bool,
    cannot_give_back: bool,
}

#[async_trait]
impl DistributedLock for ScriptedLock {
    async fn acquire(&self, key: &str, _ttl: Duration) -> Result<Option<LockLease>, CacheError> {
        if self.cannot_take {
            return Err(CacheError::Backend("Valkey is down".to_string()));
        }
        if self.asked.fetch_add(1, Ordering::SeqCst) < self.busy {
            return Ok(None);
        }
        Ok(Some(LockLease {
            key: key.to_string(),
            token: "lease".to_string(),
        }))
    }

    async fn release(&self, _lease: &LockLease) -> Result<bool, CacheError> {
        if self.cannot_give_back {
            return Err(CacheError::Backend("Valkey is down".to_string()));
        }
        Ok(true)
    }
}

#[test]
fn the_lock_is_nodes_semaphore_on_the_monitor() {
    assert_eq!(
        monitor_status_lock_key(&format!(" {} ", MONITOR.to_uppercase())),
        format!("mutex:MonitorStatusTimeline.create-{MONITOR}")
    );
    assert_eq!(
        (MONITOR_STATUS_LOCK_TTL, MONITOR_STATUS_LOCK_WAIT),
        (Duration::from_secs(5), Duration::from_secs(10))
    );
}

/// A status change waits while another holds the monitor, and goes on once
/// it is let go.
#[tokio::test]
async fn a_status_change_waits_for_the_monitor() -> TestResult {
    let locks = Arc::new(ScriptedLock {
        busy: 2,
        ..ScriptedLock::default()
    });
    let state = state_with(locks.clone(), MONITOR);
    MonitorStatusTimelineEngine::record_status_change(&state, up(MONITOR)).await?;
    assert_eq!(locks.asked.load(Ordering::SeqCst), 3);
    assert_eq!(state.store.list_monitor_timeline(MONITOR).await?.len(), 1);
    Ok(())
}

/// A status change, or a deletion of status events, gives up when another
/// holds the monitor for longer than Node waits, and records nothing; once
/// it is let go, the next goes through.
#[tokio::test(start_paused = true)]
async fn a_status_change_gives_up_on_a_monitor_held_too_long() -> TestResult {
    let locks = Arc::new(LocalCacheBackend::new(10));
    let held = locks
        .acquire(&monitor_status_lock_key(MONITOR), Duration::from_secs(600))
        .await?
        .ok_or("the monitor was not held")?;
    let state = state_with(locks.clone(), MONITOR);
    assert!(refused_for_the_lock(
        MonitorStatusTimelineEngine::record_status_change(&state, up(MONITOR)).await
    ));
    assert!(refused_for_the_lock(
        MonitorStatusTimelineEngine::delete_timeline_rows(&state, MONITOR, &[]).await
    ));
    assert!(state.store.list_monitor_timeline(MONITOR).await?.is_empty());
    locks.release(&held).await?;
    MonitorStatusTimelineEngine::record_status_change(&state, up(MONITOR)).await?;
    assert_eq!(state.store.list_monitor_timeline(MONITOR).await?.len(), 1);
    Ok(())
}

/// A lock that cannot be taken refuses the change, as Node's does when
/// Valkey cannot be reached; one that cannot be given back runs out on its
/// own, and the change stands.
#[tokio::test]
async fn a_lock_valkey_cannot_take_refuses_the_change() -> TestResult {
    let state = state_with(
        Arc::new(ScriptedLock {
            cannot_take: true,
            ..ScriptedLock::default()
        }),
        MONITOR,
    );
    assert!(refused_for_the_lock(
        MonitorStatusTimelineEngine::record_status_change(&state, up(MONITOR)).await
    ));
    assert!(state.store.list_monitor_timeline(MONITOR).await?.is_empty());

    let state = state_with(
        Arc::new(ScriptedLock {
            cannot_give_back: true,
            ..ScriptedLock::default()
        }),
        MONITOR,
    );
    MonitorStatusTimelineEngine::record_status_change(&state, up(MONITOR)).await?;
    assert_eq!(state.store.list_monitor_timeline(MONITOR).await?.len(), 1);
    Ok(())
}

/// Node holds a monitor in Valkey as redis-semaphore does (`SET` with `NX`
/// and `PX`): a status change here waits until Node lets it go, and lets go
/// of its own when done.
#[tokio::test]
async fn node_and_rust_take_turns_on_a_monitor_in_valkey() -> TestResult {
    let url = ou_testkit::or_skip!(ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)?);
    let monitor = Uuid::new_v4().to_string();
    let key = monitor_status_lock_key(&monitor);
    let node = Builder::from_config(Config::from_url(&url)?).build()?;
    node.init().await?;
    let held: Option<String> = node
        .set(
            &key,
            Uuid::new_v4().to_string().as_str(),
            Some(Expiration::PX(400)),
            Some(SetOptions::NX),
            false,
        )
        .await?;
    assert_eq!(held.as_deref(), Some("OK"));
    let state = state_with(Arc::new(ValkeyCacheBackend::connect(&url).await?), &monitor);
    let asked = Instant::now();
    MonitorStatusTimelineEngine::record_status_change(&state, up(&monitor)).await?;
    assert!(
        asked.elapsed() >= Duration::from_millis(300),
        "{:?}",
        asked.elapsed()
    );
    assert_eq!(state.store.list_monitor_timeline(&monitor).await?.len(), 1);
    let left: Option<String> = node.get(&key).await?;
    assert_eq!(left, None);
    node.quit().await?;
    Ok(())
}

/// While a monitor status operation runs longer than the initial 5s TTL,
/// `RenewableLockGuard` renews the lease every 80% of TTL (4s) via
/// `DistributedLock::extend` so another replica cannot steal the monitor (#14076).
#[derive(Debug, Default)]
struct ExtendCountingLock {
    acquired: AtomicUsize,
    extended: AtomicUsize,
    released: AtomicUsize,
}

#[async_trait]
impl DistributedLock for ExtendCountingLock {
    async fn acquire(&self, key: &str, _ttl: Duration) -> Result<Option<LockLease>, CacheError> {
        self.acquired.fetch_add(1, Ordering::SeqCst);
        Ok(Some(LockLease {
            key: key.to_string(),
            token: "renewable-token".to_string(),
        }))
    }

    async fn release(&self, _lease: &LockLease) -> Result<bool, CacheError> {
        self.released.fetch_add(1, Ordering::SeqCst);
        Ok(true)
    }

    async fn extend(&self, _lease: &LockLease, _ttl: Duration) -> Result<bool, CacheError> {
        self.extended.fetch_add(1, Ordering::SeqCst);
        Ok(true)
    }

    fn supports_extend(&self) -> bool {
        true
    }
}

#[tokio::test(start_paused = true)]
async fn a_held_monitor_lock_renews_its_lease_via_renewable_lock_guard() -> TestResult {
    let locks = Arc::new(ExtendCountingLock::default());
    let key = monitor_status_lock_key(MONITOR);
    let guard = ou_cache::RenewableLockGuard::acquire_with_retry(
        Arc::clone(&locks) as Arc<dyn DistributedLock>,
        &key,
        MONITOR_STATUS_LOCK_TTL,
        MONITOR_STATUS_LOCK_WAIT,
        ou_cache::RenewableLockOptions::default(),
    )
    .await?
    .ok_or("expected guard")?;

    // Let the background refresher arm its timer, then advance across two 4s renewal intervals.
    tokio::task::yield_now().await;
    for _ in 0..2 {
        tokio::time::advance(Duration::from_millis(4_100)).await;
        tokio::task::yield_now().await;
    }
    assert!(
        locks.extended.load(Ordering::SeqCst) >= 2,
        "expected at least 2 lease renewals, got {}",
        locks.extended.load(Ordering::SeqCst)
    );
    assert!(guard.is_held());
    assert!(!guard.is_lost());
    guard.release().await?;
    assert_eq!(locks.released.load(Ordering::SeqCst), 1);
    Ok(())
}
