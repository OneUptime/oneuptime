//! Valkey's connection, the shared cache's lookups and the locks and permits are counted as
//! Node's `Redis`, `GlobalCache` and `Semaphore` counted them (the Monitor OneUptime page's
//! Valkey, caches and locks table): on a real Valkey from `OU_TEST_VALKEY_URL` where a test
//! needs one, and in the process otherwise. The counters are this process's, and nextest runs
//! each test in a process of its own.

use fred::prelude::{ClientLike, Expiration, KeysInterface};
use fred::types::{ClusterHash, CustomCommand};
use ou_cache::redis_semaphore::{LockRequest, PermitRequest, Semaphore};
use ou_cache::{CacheBackend, LocalCacheBackend, ValkeyCacheBackend};
use ou_runtime::app_metrics::cache::{
    CACHE_EVICTION_COUNT, CACHE_REQUEST_COUNT, REDIS_CONNECTED, REDIS_RECONNECT_COUNT,
    SEMAPHORE_ACQUIRE_COUNT, SEMAPHORE_ACQUIRE_DURATION, SEMAPHORE_LOCK_LOST_COUNT,
};
use ou_runtime::app_metrics::database as db_metrics;
use ou_runtime::own_telemetry::own_telemetry_collector;
use std::time::{Duration, Instant};
use tracing::Instrument;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The Valkey to test against, or `None` (after saying so) when there is none to use.
fn valkey_url(test: &str) -> Result<Option<String>, Box<dyn std::error::Error>> {
    match std::env::var("OU_TEST_VALKEY_URL") {
        Ok(url) if !url.trim().is_empty() => Ok(Some(url)),
        _ if std::env::var("OU_TEST_REQUIRE_SERVICES").as_deref() == Ok("1") => Err(format!(
            "{test}: OU_TEST_VALKEY_URL is not set and OU_TEST_REQUIRE_SERVICES=1"
        )
        .into()),
        _ => {
            println!("{test}: skipped; set OU_TEST_VALKEY_URL to run it on Valkey");
            Ok(None)
        }
    }
}

fn attempts(kind: &str, outcome: &str) -> f64 {
    SEMAPHORE_ACQUIRE_COUNT.sum_of(&[
        ("semaphore.kind", kind),
        ("semaphore.namespace", "counted-locks"),
        ("outcome", outcome),
    ])
}

fn lost(kind: &str) -> f64 {
    SEMAPHORE_LOCK_LOST_COUNT.sum_of(&[
        ("semaphore.kind", kind),
        ("semaphore.namespace", "counted-locks"),
    ])
}

#[tokio::test]
async fn each_attempt_to_take_a_lock_or_a_permit_is_counted_by_how_it_ended() -> TestResult {
    let semaphore = Semaphore::in_process();
    let key = Uuid::new_v4().to_string();

    let held = semaphore
        .lock(LockRequest {
            lock_timeout: Some(Duration::from_secs(30)),
            ..LockRequest::new("counted-locks", key.as_str())
        })
        .await?;
    assert_eq!(attempts("lock", "acquired"), 1.0);

    // Held already: tried once, and refused.
    let refused = semaphore
        .lock(LockRequest {
            acquire_attempts_limit: Some(1),
            ..LockRequest::new("counted-locks", key.as_str())
        })
        .await;
    assert!(refused.is_err());
    assert_eq!(attempts("lock", "timeout"), 1.0);
    let timed_out = [
        ("semaphore.kind", "lock"),
        ("semaphore.namespace", "counted-locks"),
        ("outcome", "timeout"),
    ];
    assert_eq!(SEMAPHORE_ACQUIRE_DURATION.count_of(&timed_out), 1);
    semaphore.release(&held).await?;

    let permit = semaphore
        .acquire_permit(PermitRequest::new("counted-locks", key.as_str(), 2))
        .await?;
    assert_eq!(attempts("permit", "acquired"), 1.0);
    semaphore.release_permit(&permit).await?;

    // A namespace that holds an id is counted as `dynamic`, one series for all of them.
    let project = Uuid::new_v4().to_string();
    let dynamic = semaphore
        .lock(LockRequest::new(format!("project-{project}"), "sync"))
        .await?;
    assert_eq!(
        SEMAPHORE_ACQUIRE_COUNT.sum_of(&[
            ("semaphore.kind", "lock"),
            ("semaphore.namespace", "dynamic"),
            ("outcome", "acquired"),
        ]),
        1.0
    );
    semaphore.release(&dynamic).await?;
    // Given back on purpose: nothing was lost.
    assert_eq!(lost("lock"), 0.0);
    Ok(())
}

#[tokio::test]
async fn a_lock_that_ran_out_before_it_was_given_back_is_counted_lost() -> TestResult {
    let semaphore = Semaphore::in_process();

    // Never refreshed: it runs out, and keeping it finds it gone.
    let kept = semaphore
        .lock(LockRequest {
            lock_timeout: Some(Duration::from_millis(50)),
            refresh_interval: Some(Duration::ZERO),
            ..LockRequest::new("counted-locks", Uuid::new_v4().to_string())
        })
        .await?;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(!semaphore.keep_lock(&kept).await?);
    assert_eq!(lost("lock"), 1.0);

    // Refreshed only after it ran out: its refresh finds it gone.
    let _refreshed = semaphore
        .lock(LockRequest {
            lock_timeout: Some(Duration::from_millis(50)),
            refresh_interval: Some(Duration::from_millis(200)),
            ..LockRequest::new("counted-locks", Uuid::new_v4().to_string())
        })
        .await?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while lost("lock") < 2.0 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(lost("lock"), 2.0);
    Ok(())
}

#[tokio::test]
async fn each_lookup_of_the_shared_cache_is_counted_a_hit_a_miss_or_an_error() -> TestResult {
    let Some(url) = valkey_url("each_lookup_of_the_shared_cache_is_counted")? else {
        return Ok(());
    };
    let valkey = ValkeyCacheBackend::connect(&url).await?;
    let key = format!("test-cache-lookups-{}", Uuid::new_v4().simple());
    let _: () = valkey
        .client()
        .set(&key, "kept", Some(Expiration::EX(60)), None, false)
        .await?;

    assert_eq!(valkey.get(&key).await?.as_deref(), Some("kept"));
    assert_eq!(valkey.get(&format!("{key}-absent")).await?, None);
    let lookups = |outcome: &str| {
        CACHE_REQUEST_COUNT.sum_of(&[("cache.tier", "redis"), ("outcome", outcome)])
    };
    assert_eq!(lookups("hit"), 1.0);
    assert_eq!(lookups("miss"), 1.0);
    assert_eq!(lookups("error"), 0.0);

    // A value of another type: Valkey refuses the read.
    let list = format!("{key}-list");
    let _: i64 = valkey
        .client()
        .custom(
            CustomCommand::new_static("RPUSH", ClusterHash::FirstKey, false),
            vec![list.clone(), "an item".to_string()],
        )
        .await?;
    assert!(valkey.get(&list).await.is_err());
    assert_eq!(lookups("error"), 1.0);
    // Redis database operation and error counters were also updated on every Valkey GET.
    assert!(
        db_metrics::OPERATION_COUNT.sum_of(&[
            ("db.system.name", "redis"),
            ("db.operation.name", "GET"),
            ("db.pool.role", "default"),
            ("outcome", "success"),
        ]) >= 2.0
    );
    assert!(
        db_metrics::OPERATION_COUNT.sum_of(&[
            ("db.system.name", "redis"),
            ("db.operation.name", "GET"),
            ("db.pool.role", "default"),
            ("outcome", "error"),
        ]) >= 1.0
    );
    assert!(
        db_metrics::ERROR_COUNT.sum_of(&[
            ("db.system.name", "redis"),
            ("db.operation.name", "GET"),
            ("db.pool.role", "default"),
            ("error.type", "WRONGTYPE"),
        ]) >= 1.0
    );
    let _: i64 = valkey.client().del(vec![key, list]).await?;
    Ok(())
}

/// In the trace of a request each command is a span. It does not say the key, which may name a
/// person.
#[tokio::test]
async fn a_command_is_a_span_of_the_trace_it_is_asked_in() -> TestResult {
    let Some(url) = valkey_url("a_command_is_a_span_of_the_trace")? else {
        return Ok(());
    };
    let valkey = ValkeyCacheBackend::connect(&url).await?;
    let key = format!("test-cache-span-{}", Uuid::new_v4().simple());
    let collector = own_telemetry_collector();
    collector.configure(false, true, false, 1.0);
    let tee = collector.tee_subscriber(tracing::Dispatch::none());
    let _traces = tracing::subscriber::set_default(tee);
    let request = tracing::info_span!("request");
    assert_eq!(valkey.get(&key).instrument(request).await?, None);

    let spans = collector.drain_spans(100);
    let [command, request] = spans.as_slice() else {
        return Err(format!("not one command of a request: {spans:?}").into());
    };
    assert_eq!((command.name.as_str(), command.kind), ("GET", 3));
    assert_eq!(command.parent_span_id.as_ref(), Some(&request.span_id));
    let database = ("db.system.name".to_string(), "redis".into());
    assert!(command.attributes.contains(&database), "{command:?}");
    assert!(!format!("{command:?}").contains(&key), "{command:?}");
    Ok(())
}

#[tokio::test]
async fn in_memory_ttl_cache_counts_lookups_and_evictions() -> TestResult {
    let cache = LocalCacheBackend::new(2);
    assert_eq!(cache.get("absent").await?, None);
    cache
        .set("k1", "v1".to_string(), Duration::from_secs(60))
        .await?;
    assert_eq!(cache.get("k1").await?.as_deref(), Some("v1"));

    assert_eq!(
        CACHE_REQUEST_COUNT.sum_of(&[("cache.tier", "memory_ttl"), ("outcome", "hit")]),
        1.0
    );
    assert_eq!(
        CACHE_REQUEST_COUNT.sum_of(&[("cache.tier", "memory_ttl"), ("outcome", "miss")]),
        1.0
    );

    // An entry whose time is over is never read again, and counted once it is cleared away.
    cache
        .set("short", "ephemeral".to_string(), Duration::from_millis(20))
        .await?;
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert_eq!(cache.get("short").await?, None);
    let expired =
        || CACHE_EVICTION_COUNT.sum_of(&[("cache.tier", "memory_ttl"), ("reason", "ttl")]);
    let deadline = Instant::now() + Duration::from_secs(10);
    while expired() < 1.0 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
        cache.run_pending_tasks().await;
    }
    assert_eq!(expired(), 1.0);

    // Exceed capacity (2) so moka evicts at least one entry for capacity.
    for idx in 0..8 {
        cache
            .set(
                &format!("cap-{idx}"),
                "value".to_string(),
                Duration::from_secs(60),
            )
            .await?;
    }
    cache.run_pending_tasks().await;
    assert!(
        CACHE_EVICTION_COUNT.sum_of(&[("cache.tier", "memory_ttl"), ("reason", "capacity")]) >= 1.0
    );
    Ok(())
}

#[tokio::test]
async fn each_reconnection_of_the_servers_valkey_client_is_counted() -> TestResult {
    let Some(url) = valkey_url("each_reconnection_of_the_servers_valkey_client_is_counted")? else {
        return Ok(());
    };
    let valkey = ValkeyCacheBackend::connect(&url).await?;
    valkey.record_connection_metrics("primary");
    let connected = || REDIS_CONNECTED.read_now();
    let primary = vec![("redis.client".to_string(), "primary".to_string())];
    assert_eq!(connected(), vec![(1.0, primary.clone())]);

    // Its own connection, closed from another: no other client of the shared Valkey is touched.
    let id: i64 = valkey
        .client()
        .custom(
            CustomCommand::new_static("CLIENT", ClusterHash::Random, false),
            vec!["ID".to_string()],
        )
        .await?;
    let other = ValkeyCacheBackend::connect(&url).await?;
    let _: i64 = other
        .client()
        .custom(
            CustomCommand::new_static("CLIENT", ClusterHash::Random, false),
            vec!["KILL".to_string(), "ID".to_string(), id.to_string()],
        )
        .await?;

    let reconnects = || REDIS_RECONNECT_COUNT.sum_of(&[("redis.client", "primary")]);
    let deadline = Instant::now() + Duration::from_secs(15);
    while reconnects() < 1.0 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(reconnects(), 1.0);
    // Commands are refused until the server has seen that Valkey is back.
    while let Err(error) = valkey
        .client()
        .get::<Option<String>, _>("test-reconnected")
        .await
    {
        if Instant::now() > deadline {
            return Err(error.into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(valkey.client().is_connected());
    assert_eq!(connected(), vec![(1.0, primary)]);
    Ok(())
}
