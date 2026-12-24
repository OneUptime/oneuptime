//! The single-node backend: in-process cache with TTLs, lease locks, and broadcast pub/sub.

use ou_cache::{
    AtomicCacheBackend, CacheBackend, CacheStructures, DistributedLock, LocalCacheBackend,
    LockLease, PubSubBackend,
};
use std::sync::Arc;
use std::time::{Duration, Instant};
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

/// What the next server needs is where this one was told to keep it, however it is written, and
/// not in this one's memory.
#[tokio::test]
async fn the_values_of_some_namespaces_outlive_the_process() -> TestResult {
    let outside = Arc::new(LocalCacheBackend::new(100));
    let server = || LocalCacheBackend::new(100).keeping_in(outside.clone(), &["levels", "moves"]);
    let ttl = Duration::from_secs(60);
    let cache = server();
    for key in [
        "levels-1",
        "levels-2",
        "levels-3",
        "levels",
        "levelsets-1",
        "my-levels-1",
    ] {
        cache.set(key, "alice".to_string(), ttl).await?;
        assert_eq!(cache.get(key).await?.as_deref(), Some("alice"), "{key}");
    }
    assert!(
        cache
            .set_if_absent("moves-1", "bob".to_string(), ttl)
            .await?
    );
    assert!(
        !cache
            .set_if_absent("moves-1", "carol".to_string(), ttl)
            .await?
    );
    assert_eq!(cache.increment_with_expiry("moves-2", ttl).await?, 1);

    let next = server();
    for (key, kept) in [
        ("levels-1", Some("alice")),
        ("moves-1", Some("bob")),
        ("moves-2", Some("1")),
        ("levels", None),
        ("levelsets-1", None),
        ("my-levels-1", None),
    ] {
        assert_eq!(next.get(key).await?.as_deref(), kept, "{key}");
        assert_eq!(outside.get(key).await?.as_deref(), kept, "{key}");
    }
    next.delete("levels-1").await?;
    assert_eq!(cache.get("levels-1").await?, None);
    assert_eq!(next.take("levels-2").await?.as_deref(), Some("alice"));
    assert_eq!(cache.get("levels-2").await?, None);
    assert!(!next.delete_if_value("levels-3", "bob").await?);
    assert!(next.delete_if_value("levels-3", "alice").await?);
    assert_eq!(cache.get("levels-3").await?, None);

    // Its sets too, and the keys that have a colon after the namespace.
    let erased = "levels:erased";
    cache.set_add_with_expiry(erased, "session-1", ttl).await?;
    cache.set_add_with_expiry(erased, "session-2", ttl).await?;
    let gone = ["session-2".to_string()];
    cache.set_remove(erased, &gone).await?;
    let next = server();
    assert!(next.set_contains(erased, "session-1").await?);
    assert!(!next.set_contains(erased, "session-2").await?);
    assert_eq!(next.set_members(erased).await?, ["session-1"]);
    assert_eq!(outside.set_members(erased).await?, ["session-1"]);
    Ok(())
}

/// A value is stored only where none is held, or where the one held has
/// expired.
#[tokio::test]
async fn a_value_is_set_only_where_none_is_held() -> TestResult {
    let cache = LocalCacheBackend::new(100);
    let ttl = Duration::from_secs(10);
    assert!(cache.set_if_absent("nx", "first".to_string(), ttl).await?);
    assert!(!cache.set_if_absent("nx", "second".to_string(), ttl).await?);
    assert_eq!(cache.get("nx").await?.as_deref(), Some("first"));
    cache
        .set("short", "old".to_string(), Duration::from_millis(15))
        .await?;
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(cache.set_if_absent("short", "new".to_string(), ttl).await?);
    assert_eq!(cache.get("short").await?.as_deref(), Some("new"));
    Ok(())
}

/// A take hands a value over once and leaves nothing; an expired one is
/// nobody's.
#[tokio::test]
async fn a_take_hands_a_value_over_once() -> TestResult {
    let cache = LocalCacheBackend::new(100);
    let ttl = Duration::from_secs(10);
    cache.set("one-use", "v".to_string(), ttl).await?;
    assert_eq!(cache.take("one-use").await?.as_deref(), Some("v"));
    assert_eq!(cache.take("one-use").await?, None);
    assert_eq!(cache.get("one-use").await?, None);
    cache
        .set("short", "v".to_string(), Duration::from_millis(15))
        .await?;
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(cache.take("short").await?, None);
    Ok(())
}

/// Of many takes of one value at once, one gets it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn of_takes_at_once_one_gets_the_value() -> TestResult {
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    for round in 0..50 {
        let key = format!("race-{round}");
        cache
            .set(&key, "v".to_string(), Duration::from_secs(10))
            .await?;
        let takers: Vec<_> = (0..8)
            .map(|_| {
                let (cache, key) = (Arc::clone(&cache), key.clone());
                tokio::spawn(async move { cache.take(&key).await })
            })
            .collect();
        let mut taken = 0;
        for taker in takers {
            taken += usize::from(timeout(Duration::from_secs(10), taker).await???.is_some());
        }
        assert_eq!(taken, 1, "round {round}");
    }
    Ok(())
}

/// A value is deleted only by a caller naming it, while it lives.
#[tokio::test]
async fn a_value_is_deleted_only_by_a_caller_naming_it() -> TestResult {
    let cache = LocalCacheBackend::new(100);
    cache
        .set("fence", "ours".to_string(), Duration::from_secs(10))
        .await?;
    assert!(!cache.delete_if_value("fence", "theirs").await?);
    assert_eq!(cache.get("fence").await?.as_deref(), Some("ours"));
    assert!(cache.delete_if_value("fence", "ours").await?);
    assert!(!cache.delete_if_value("fence", "ours").await?);
    cache
        .set("short", "ours".to_string(), Duration::from_millis(15))
        .await?;
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(!cache.delete_if_value("short", "ours").await?);
    Ok(())
}

/// A store that is full takes in what is new and forgets what nobody used for the longest time:
/// a sign-in's challenge, or the mark that a message was sent, is there a moment later (#17694).
#[tokio::test]
async fn a_full_store_takes_in_what_is_new_and_forgets_the_oldest() -> TestResult {
    let cache = LocalCacheBackend::new(100);
    let ttl = Duration::from_secs(60);
    for i in 0..100 {
        let key = format!("old-{i}");
        cache.set(&key, "v".to_string(), ttl).await?;
        // Asked for again and again, as a counter or a mark is.
        for _ in 0..3 {
            assert!(cache.get(&key).await?.is_some());
        }
    }
    cache.run_pending_tasks().await;
    for i in 0..20 {
        assert!(
            cache
                .set_if_absent(&format!("new-{i}"), "v".to_string(), ttl)
                .await?
        );
        cache.run_pending_tasks().await;
    }
    for i in 0..20 {
        assert!(cache.get(&format!("new-{i}")).await?.is_some(), "new-{i}");
        assert!(cache.get(&format!("old-{i}")).await?.is_none(), "old-{i}");
    }
    Ok(())
}

/// What has expired leaves on its own, also where nobody asks for it again: a server runs for
/// months, and what it kept for a minute takes no room after it.
#[tokio::test]
async fn what_has_expired_leaves_also_where_nobody_asks_for_it() -> TestResult {
    let cache = LocalCacheBackend::new(100);
    cache
        .set("kept", "v".to_string(), Duration::from_secs(60))
        .await?;
    for i in 0..99 {
        cache
            .set(
                &format!("short-{i}"),
                "v".to_string(),
                Duration::from_millis(15),
            )
            .await?;
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    let only_the_kept = "LocalCacheBackend { entry_count: 1 }";
    while format!("{cache:?}") != only_the_kept && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
        cache.run_pending_tasks().await;
    }
    assert_eq!(format!("{cache:?}"), only_the_kept);
    assert_eq!(cache.get("kept").await?.as_deref(), Some("v"));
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

/// Subsequent increments within a fixed window must NEVER slide the first
/// increment's expiry forward (lockout / rate-limit window parity with Node).
#[tokio::test]
async fn increment_with_expiry_sets_ttl_once_and_never_extends_window() -> TestResult {
    let cache = LocalCacheBackend::new(100);
    let ttl = Duration::from_millis(120);

    assert_eq!(cache.increment_with_expiry("attempts:s1", ttl).await?, 1);
    assert_eq!(cache.get("attempts:s1").await?.as_deref(), Some("1"));

    // Increment again halfway through the window: count advances, expiry must NOT slide.
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(cache.increment_with_expiry("attempts:s1", ttl).await?, 2);
    assert_eq!(cache.get("attempts:s1").await?.as_deref(), Some("2"));

    // Sleep another 80ms (total ~140ms > 120ms original TTL, but < 60 + 120 = 180ms).
    // If the second increment had extended the TTL, the key would still be alive.
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(cache.get("attempts:s1").await?, None);

    // Next increment starts a fresh window at 1.
    assert_eq!(cache.increment_with_expiry("attempts:s1", ttl).await?, 1);
    Ok(())
}

#[tokio::test]
async fn increment_by_with_expiry_handles_deltas_and_rejects_non_integers() -> TestResult {
    let cache = LocalCacheBackend::new(100);
    let ttl = Duration::from_secs(10);

    assert_eq!(cache.increment_by_with_expiry("bytes", 5, ttl).await?, 5);
    assert_eq!(cache.increment_by_with_expiry("bytes", 7, ttl).await?, 12);
    assert_eq!(cache.get("bytes").await?.as_deref(), Some("12"));

    // Overflowing i64 is refused.
    assert!(cache
        .increment_by_with_expiry("bytes", u64::MAX, ttl)
        .await
        .is_err());
    assert_eq!(cache.get("bytes").await?.as_deref(), Some("12"));

    // A non-integer value already stored under the key is refused and left untouched.
    cache.set("not-a-count", "hello".to_string(), ttl).await?;
    assert!(cache
        .increment_with_expiry("not-a-count", ttl)
        .await
        .is_err());
    assert_eq!(cache.get("not-a-count").await?.as_deref(), Some("hello"));
    Ok(())
}

/// Node's `GlobalCache.incrementIfBelow`: a count that stops at its limit, where a refused
/// call adds nothing, in a window the first increment starts and nothing moves.
#[tokio::test]
async fn increment_if_below_stops_at_its_limit_and_a_refusal_adds_nothing() -> TestResult {
    let cache = LocalCacheBackend::new(100);
    let ttl = Duration::from_millis(150);

    assert_eq!(cache.increment_if_below("budget", 2, ttl).await?, Some(1));
    tokio::time::sleep(Duration::from_millis(70)).await;
    assert_eq!(cache.increment_if_below("budget", 2, ttl).await?, Some(2));
    // At the limit: refused, and the count stays where it was.
    assert_eq!(cache.increment_if_below("budget", 2, ttl).await?, None);
    assert_eq!(cache.get("budget").await?.as_deref(), Some("2"));
    // A higher limit, on the same counter, still counts on from it.
    assert_eq!(cache.increment_if_below("budget", 3, ttl).await?, Some(3));

    // The window started with the first increment: past it, the count starts again.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(cache.get("budget").await?, None);
    assert_eq!(cache.increment_if_below("budget", 2, ttl).await?, Some(1));

    // A limit of none refuses the first call too, and makes no key.
    assert_eq!(cache.increment_if_below("none", 0, ttl).await?, None);
    assert_eq!(cache.get("none").await?, None);

    // A value that is no count is refused and left as it is.
    cache
        .set("not-a-count", "hello".to_string(), Duration::from_secs(10))
        .await?;
    assert!(cache
        .increment_if_below("not-a-count", 5, ttl)
        .await
        .is_err());
    assert_eq!(cache.get("not-a-count").await?.as_deref(), Some("hello"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_increment_if_below_never_passes_its_limit() -> TestResult {
    let cache = Arc::new(LocalCacheBackend::new(100));
    let ttl = Duration::from_secs(10);
    let tasks: Vec<_> = (0..16)
        .map(|_| {
            let cache = Arc::clone(&cache);
            tokio::spawn(async move { cache.increment_if_below("shared", 5, ttl).await })
        })
        .collect();
    let mut taken = Vec::new();
    for task in tasks {
        if let Some(count) = task.await?? {
            taken.push(count);
        }
    }
    taken.sort_unstable();
    assert_eq!(taken, vec![1, 2, 3, 4, 5]);
    assert_eq!(cache.get("shared").await?.as_deref(), Some("5"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_increment_with_expiry_counts_every_call() -> TestResult {
    let cache = Arc::new(LocalCacheBackend::new(100));
    let ttl = Duration::from_secs(10);
    let tasks: Vec<_> = (0..8)
        .map(|_| {
            let cache = Arc::clone(&cache);
            tokio::spawn(async move {
                let mut seen = Vec::with_capacity(25);
                for _ in 0..25 {
                    seen.push(cache.increment_with_expiry("race-counter", ttl).await?);
                }
                Ok::<Vec<u64>, ou_cache::CacheError>(seen)
            })
        })
        .collect();

    let mut all_counts = Vec::with_capacity(200);
    for task in tasks {
        all_counts.extend(timeout(Duration::from_secs(10), task).await???);
    }
    all_counts.sort_unstable();
    let expected: Vec<u64> = (1..=200).collect();
    assert_eq!(all_counts, expected);
    assert_eq!(cache.get("race-counter").await?.as_deref(), Some("200"));
    Ok(())
}
