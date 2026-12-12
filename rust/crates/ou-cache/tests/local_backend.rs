//! The single-node backend: in-process cache with TTLs, lease locks, and broadcast pub/sub.

use ou_cache::{CacheBackend, DistributedLock, LocalCacheBackend, LockLease, PubSubBackend};
use std::time::Duration;
use tokio::time::timeout;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn cache_returns_what_was_set_until_deleted() -> TestResult {
    let cache = LocalCacheBackend::new(100);
    assert_eq!(cache.get("k1").await?, None);
    cache
        .set("k1", "v1".to_string(), Duration::from_secs(10))
        .await?;
    assert_eq!(cache.get("k1").await?.as_deref(), Some("v1"));
    cache
        .set("k1", "v2".to_string(), Duration::from_secs(10))
        .await?;
    assert_eq!(cache.get("k1").await?.as_deref(), Some("v2"));
    cache.delete("k1").await?;
    assert_eq!(cache.get("k1").await?, None);
    // Deleting what is not there is not an error.
    cache.delete("k1").await?;
    Ok(())
}

#[tokio::test]
async fn cached_value_is_gone_once_its_ttl_passes() -> TestResult {
    let cache = LocalCacheBackend::new(100);
    cache
        .set("short", "bye".to_string(), Duration::from_millis(15))
        .await?;
    cache
        .set("long", "stays".to_string(), Duration::from_secs(10))
        .await?;
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(cache.get("short").await?, None);
    assert_eq!(cache.get("long").await?.as_deref(), Some("stays"));
    Ok(())
}

#[tokio::test]
async fn debug_output_names_the_backend_and_its_entry_count() {
    let cache = LocalCacheBackend::new(100);
    assert_eq!(format!("{cache:?}"), "LocalCacheBackend { entry_count: 0 }");
}

#[tokio::test]
async fn lock_is_exclusive_until_its_holder_releases_it() -> TestResult {
    let locks = LocalCacheBackend::new(100);
    let lease = locks
        .acquire("job-1", Duration::from_secs(10))
        .await?
        .ok_or("the first acquire gets the lock")?;
    assert_eq!(lease.key, "job-1");
    assert!(locks
        .acquire("job-1", Duration::from_secs(10))
        .await?
        .is_none());
    // Another key is a different lock.
    assert!(locks
        .acquire("job-2", Duration::from_secs(10))
        .await?
        .is_some());

    assert!(locks.release(&lease).await?);
    // Releasing twice does nothing the second time.
    assert!(!locks.release(&lease).await?);
    assert!(locks
        .acquire("job-1", Duration::from_secs(10))
        .await?
        .is_some());
    Ok(())
}

#[tokio::test]
async fn release_needs_the_holders_token() -> TestResult {
    let locks = LocalCacheBackend::new(100);
    let lease = locks
        .acquire("job-1", Duration::from_secs(10))
        .await?
        .ok_or("the first acquire gets the lock")?;
    let impostor = LockLease {
        key: "job-1".to_string(),
        token: "wrong-token".to_string(),
    };
    assert!(!locks.release(&impostor).await?);
    assert!(locks
        .acquire("job-1", Duration::from_secs(10))
        .await?
        .is_none());
    assert!(locks.release(&lease).await?);
    Ok(())
}

#[tokio::test]
async fn expired_lock_can_be_taken_and_the_old_lease_no_longer_releases_it() -> TestResult {
    let locks = LocalCacheBackend::new(100);
    let stale = locks
        .acquire("job-1", Duration::from_millis(15))
        .await?
        .ok_or("the first acquire gets the lock")?;
    tokio::time::sleep(Duration::from_millis(30)).await;
    let fresh = locks
        .acquire("job-1", Duration::from_secs(10))
        .await?
        .ok_or("an expired lock can be taken")?;
    assert_ne!(fresh.token, stale.token);
    assert!(!locks.release(&stale).await?);
    assert!(locks.release(&fresh).await?);
    Ok(())
}

#[tokio::test]
async fn subscriber_receives_what_is_published_on_its_channel_only() -> TestResult {
    let bus = LocalCacheBackend::new(100);
    let mut events = bus.subscribe("events").await?;
    bus.publish("other", "not-for-events".to_string()).await?;
    bus.publish("events", "incident:1".to_string()).await?;
    let received = timeout(Duration::from_secs(1), events.recv()).await?;
    assert_eq!(received.as_deref(), Some("incident:1"));
    Ok(())
}

#[tokio::test]
async fn publishing_with_no_subscriber_left_succeeds() -> TestResult {
    let bus = LocalCacheBackend::new(100);
    // No one ever subscribed.
    bus.publish("cold", "no-listener".to_string()).await?;

    // The only subscriber went away: its forwarder stops at the next message.
    let events = bus.subscribe("events").await?;
    drop(events);
    bus.publish("events", "after-drop-1".to_string()).await?;
    tokio::task::yield_now().await;
    bus.publish("events", "after-drop-2".to_string()).await?;

    // A new subscriber still gets new messages.
    let mut again = bus.subscribe("events").await?;
    bus.publish("events", "fresh".to_string()).await?;
    let received = timeout(Duration::from_secs(1), again.recv()).await?;
    assert_eq!(received.as_deref(), Some("fresh"));
    Ok(())
}

#[tokio::test]
async fn subscription_survives_falling_behind_a_burst() -> TestResult {
    let bus = LocalCacheBackend::new(100);
    let mut events = bus.subscribe("events").await?;

    // More than the channel buffers (256 broadcast + 256 delivery) arrive before the
    // subscriber reads one: the oldest are lost, but the subscription goes on.
    for i in 0..600 {
        bus.publish("events", format!("burst-{i}")).await?;
    }
    let mut kept = Vec::new();
    while let Ok(Some(message)) = timeout(Duration::from_millis(100), events.recv()).await {
        kept.push(message);
    }
    assert_eq!(kept.len(), 256);
    assert_eq!(kept.first().map(String::as_str), Some("burst-344"));
    assert_eq!(kept.last().map(String::as_str), Some("burst-599"));

    bus.publish("events", "after-the-burst".to_string()).await?;
    let next = timeout(Duration::from_secs(1), events.recv()).await?;
    assert_eq!(next.as_deref(), Some("after-the-burst"));
    Ok(())
}

#[tokio::test]
async fn dropping_the_backend_ends_its_subscriptions() -> TestResult {
    let bus = LocalCacheBackend::new(100);
    let mut events = bus.subscribe("events").await?;
    drop(bus);
    // No one can publish any more: the subscriber sees the end instead of waiting forever.
    assert_eq!(timeout(Duration::from_secs(1), events.recv()).await?, None);
    Ok(())
}
