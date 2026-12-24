//! Node's `Semaphore` locks and permit pools (`ou_cache::redis_semaphore`), in the process
//! and on a real Valkey from `OU_TEST_VALKEY_URL` (e.g. `redis://127.0.0.1:6379`), where
//! their keys are checked against redis-semaphore 5.6.1's.
//!
//! Without a Valkey each test runs in the process alone, after saying so, unless
//! `OU_TEST_REQUIRE_SERVICES=1`, which makes it fail instead. Every test takes its locks
//! under a namespace of its own, unique per run, and every key it makes lasts a few
//! seconds at most, so a test that fails half-way leaves nothing behind for long.

use fred::prelude::{ClientLike, Expiration, KeysInterface};
use fred::types::{ClusterHash, CustomCommand};
use ou_cache::redis_semaphore::{
    LockKind, LockLostCallback, LockRequest, LostLockError, PermitRequest, Semaphore,
    SemaphoreError, PERMIT_LIMIT_ERROR,
};
use ou_cache::ValkeyCacheBackend;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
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
            println!("{test}: in the process only; set OU_TEST_VALKEY_URL to run it on Valkey");
            Ok(None)
        }
    }
}

/// Where a test runs: a semaphore, Valkey's client for a look at its keys (`None` in the
/// process), and the namespace of the test's locks.
struct Place {
    semaphore: Semaphore,
    valkey: Option<fred::clients::Client>,
    namespace: String,
}

impl Place {
    fn lock(&self, key: &str) -> LockRequest {
        LockRequest::new(self.namespace.clone(), key)
    }

    /// A lock request that tries once: it hears at once whether the lock is free.
    fn lock_once(&self, key: &str) -> LockRequest {
        LockRequest {
            acquire_attempts_limit: Some(1),
            ..self.lock(key)
        }
    }

    fn permit(&self, key: &str, limit: u32) -> PermitRequest {
        PermitRequest::new(self.namespace.clone(), key, limit)
    }

    fn permit_once(&self, key: &str, limit: u32) -> PermitRequest {
        PermitRequest {
            acquire_attempts_limit: Some(1),
            ..self.permit(key, limit)
        }
    }
}

/// The places `test` runs in: the process, and Valkey when there is one.
async fn places(test: &str) -> Result<Vec<Place>, Box<dyn std::error::Error>> {
    let namespace = || format!("ou-cache-test:{}:{test}", Uuid::new_v4());
    let mut places = vec![Place {
        semaphore: Semaphore::from_backend(None),
        valkey: None,
        namespace: namespace(),
    }];
    if let Some(url) = valkey_url(test)? {
        let backend = ValkeyCacheBackend::connect(&url).await?;
        places.push(Place {
            semaphore: Semaphore::from_backend(Some(&backend)),
            valkey: Some(backend.client().clone()),
            namespace: namespace(),
        });
    }
    Ok(places)
}

/// A callback that counts the losses it is told of, and keeps the last.
fn counting_callback() -> (
    LockLostCallback,
    Arc<AtomicUsize>,
    Arc<Mutex<Option<String>>>,
) {
    let count = Arc::new(AtomicUsize::new(0));
    let last = Arc::new(Mutex::new(None));
    let (count_seen, last_seen) = (count.clone(), last.clone());
    let callback: LockLostCallback = Arc::new(move |lost: LostLockError| {
        count_seen.fetch_add(1, Ordering::SeqCst);
        *last_seen.lock() = Some(lost.to_string());
    });
    (callback, count, last)
}

/// `Date.now()`.
fn now_in_ms() -> Result<u64, Box<dyn std::error::Error>> {
    Ok(u64::try_from(
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis(),
    )?)
}

/// What a pool's sorted set holds: each member and its score.
async fn pool_members(
    valkey: &fred::clients::Client,
    key: &str,
) -> Result<Vec<(String, u64)>, Box<dyn std::error::Error>> {
    let flat: Vec<String> = valkey
        .custom(
            CustomCommand::new_static("ZRANGE", ClusterHash::FirstKey, false),
            vec![key, "0", "-1", "WITHSCORES"],
        )
        .await?;
    flat.chunks(2)
        .map(|pair| match pair {
            [member, score] => Ok((member.clone(), score.parse::<u64>()?)),
            _ => Err("ZRANGE answered an odd list".into()),
        })
        .collect()
}

#[tokio::test]
async fn a_lock_is_held_under_nodes_key_until_it_is_given_back() -> TestResult {
    for place in places("held").await? {
        let lock = place.semaphore.lock(place.lock("lock")).await?;
        assert!(lock.is_acquired());
        assert_eq!(lock.key(), format!("mutex:{}-lock", place.namespace));
        assert!(format!("{lock:?}").contains(lock.key()));
        if let Some(valkey) = &place.valkey {
            let holder: Option<String> = valkey.get(lock.key()).await?;
            assert_eq!(holder.as_deref(), Some(lock.identifier()));
            assert!(Uuid::parse_str(lock.identifier()).is_ok());
            // Five seconds, Semaphore.lock's own default.
            let ttl: i64 = valkey.pttl(lock.key()).await?;
            assert!((4_000..=5_000).contains(&ttl), "{ttl}");
        }

        // A taker that tries once hears at once, in redis-semaphore's words.
        let started = Instant::now();
        let refused = place.semaphore.lock(place.lock_once("lock")).await;
        assert!(started.elapsed() < Duration::from_millis(500));
        match refused {
            Err(error) => {
                assert!(error.is_timeout());
                assert_eq!(
                    error.to_string(),
                    format!("Acquire mutex mutex:{}-lock timeout", place.namespace)
                );
            }
            Ok(_) => return Err("a held lock was taken twice".into()),
        }

        place.semaphore.release(&lock).await?;
        assert!(!lock.is_acquired());
        if let Some(valkey) = &place.valkey {
            let exists: i64 = valkey.exists(lock.key()).await?;
            assert_eq!(exists, 0);
        }
        // Given back twice: nothing more is done.
        place.semaphore.release(&lock).await?;
        let again = place.semaphore.lock(place.lock_once("lock")).await?;
        place.semaphore.release(&again).await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_waiter_takes_the_lock_once_it_is_given_back_or_gives_up() -> TestResult {
    for place in places("waiter").await? {
        let lock = place.semaphore.lock(place.lock("lock")).await?;

        let started = Instant::now();
        let gave_up = place
            .semaphore
            .lock(LockRequest {
                acquire_timeout: Some(Duration::from_millis(300)),
                ..place.lock("lock")
            })
            .await;
        assert!(gave_up.is_err_and(|error| error.is_timeout()));
        assert!(started.elapsed() >= Duration::from_millis(300));

        let waiter = {
            let semaphore = place.semaphore.clone();
            let request = LockRequest {
                acquire_timeout: Some(Duration::from_secs(5)),
                ..place.lock("lock")
            };
            tokio::spawn(async move { semaphore.lock(request).await })
        };
        tokio::time::sleep(Duration::from_millis(200)).await;
        place.semaphore.release(&lock).await?;
        let taken = waiter.await??;
        assert!(taken.is_acquired());
        assert_ne!(taken.identifier(), lock.identifier());
        place.semaphore.release(&taken).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_holder_at_a_time_holds_a_lock() -> TestResult {
    for place in places("exclusive").await? {
        let inside = Arc::new(AtomicUsize::new(0));
        let most_inside = Arc::new(AtomicUsize::new(0));
        let mut takers = Vec::new();
        for _ in 0..6 {
            let (semaphore, request) = (place.semaphore.clone(), place.lock("lock"));
            let (inside, most_inside) = (inside.clone(), most_inside.clone());
            takers.push(tokio::spawn(async move {
                let lock = semaphore.lock(request).await?;
                let now_inside = inside.fetch_add(1, Ordering::SeqCst) + 1;
                most_inside.fetch_max(now_inside, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(30)).await;
                inside.fetch_sub(1, Ordering::SeqCst);
                semaphore.release(&lock).await
            }));
        }
        for taker in takers {
            taker.await??;
        }
        assert_eq!(most_inside.load(Ordering::SeqCst), 1);
    }
    Ok(())
}

#[tokio::test]
async fn a_held_lock_is_refreshed_until_it_is_given_back() -> TestResult {
    for place in places("refreshed").await? {
        let lock = place
            .semaphore
            .lock(LockRequest {
                lock_timeout: Some(Duration::from_millis(1_000)),
                refresh_interval: Some(Duration::from_millis(200)),
                ..place.lock("lock")
            })
            .await?;
        tokio::time::sleep(Duration::from_millis(1_800)).await;
        assert!(lock.is_acquired());
        assert!(place
            .semaphore
            .lock(place.lock_once("lock"))
            .await
            .is_err_and(|error| error.is_timeout()));
        if let Some(valkey) = &place.valkey {
            let ttl: i64 = valkey.pttl(lock.key()).await?;
            assert!((1..=1_000).contains(&ttl), "{ttl}");
        }
        place.semaphore.release(&lock).await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_lock_never_refreshed_runs_out_and_keep_lock_finds_it_gone() -> TestResult {
    for place in places("unrefreshed").await? {
        let lock = place
            .semaphore
            .lock(LockRequest {
                lock_timeout: Some(Duration::from_millis(200)),
                refresh_interval: Some(Duration::ZERO),
                ..place.lock("lock")
            })
            .await?;
        tokio::time::sleep(Duration::from_millis(400)).await;
        let other = place.semaphore.lock(place.lock_once("lock")).await?;
        // Someone else's now; keep_lock says so, and marks nothing, as Node's does.
        assert!(!place.semaphore.keep_lock(&lock).await?);
        assert!(lock.is_acquired());
        // Giving back the old one leaves the new holder's.
        place.semaphore.release(&lock).await?;
        assert!(place.semaphore.keep_lock(&other).await?);
        place.semaphore.release(&other).await?;
    }
    Ok(())
}

#[tokio::test]
async fn keep_lock_holds_a_lock_for_another_lock_timeout() -> TestResult {
    for place in places("kept").await? {
        let lock = place
            .semaphore
            .lock(LockRequest {
                lock_timeout: Some(Duration::from_millis(1_000)),
                refresh_interval: Some(Duration::ZERO),
                ..place.lock("lock")
            })
            .await?;
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert!(place.semaphore.keep_lock(&lock).await?);
        tokio::time::sleep(Duration::from_millis(600)).await;
        // 1.2 s after it was taken, 0.6 s after it was kept: still held.
        assert!(place
            .semaphore
            .lock(place.lock_once("lock"))
            .await
            .is_err_and(|error| error.is_timeout()));
        if let Some(valkey) = &place.valkey {
            let ttl: i64 = valkey.pttl(lock.key()).await?;
            assert!((1..=400).contains(&ttl), "{ttl}");
        }
        place.semaphore.release(&lock).await?;
        // Given back: false, without asking.
        assert!(!place.semaphore.keep_lock(&lock).await?);
    }
    Ok(())
}

#[tokio::test]
async fn a_lock_dropped_without_being_given_back_runs_out() -> TestResult {
    for place in places("dropped").await? {
        let lock = place
            .semaphore
            .lock(LockRequest {
                lock_timeout: Some(Duration::from_millis(300)),
                refresh_interval: Some(Duration::from_millis(100)),
                ..place.lock("lock")
            })
            .await?;
        drop(lock);
        tokio::time::sleep(Duration::from_millis(700)).await;
        let again = place.semaphore.lock(place.lock_once("lock")).await?;
        place.semaphore.release(&again).await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_lock_taken_from_its_holder_is_told_once_and_left_to_the_new_one() -> TestResult {
    for place in places("lost-lock").await? {
        let Some(valkey) = &place.valkey else {
            continue;
        };
        let (callback, count, last) = counting_callback();
        let lock = place
            .semaphore
            .lock(LockRequest {
                refresh_interval: Some(Duration::from_millis(50)),
                on_lock_lost: Some(callback),
                ..place.lock("lock")
            })
            .await?;
        let _: () = valkey
            .set(
                lock.key(),
                "someone-else",
                Some(Expiration::PX(5_000)),
                None,
                false,
            )
            .await?;
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(!lock.is_acquired());
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert_eq!(
            last.lock().as_deref(),
            Some(format!("Lost mutex for key mutex:{}-lock", place.namespace).as_str())
        );
        place.semaphore.release(&lock).await?;
        let holder: Option<String> = valkey.get(lock.key()).await?;
        assert_eq!(holder.as_deref(), Some("someone-else"));
        let _: i64 = valkey.del(lock.key()).await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_pool_lets_its_limit_in_and_turns_the_next_away() -> TestResult {
    for place in places("pool").await? {
        let first = place
            .semaphore
            .acquire_permit(place.permit("pool", 2))
            .await?;
        let second = place
            .semaphore
            .acquire_permit(place.permit("pool", 2))
            .await?;
        assert_eq!(first.key(), format!("semaphore:{}-pool", place.namespace));
        assert!(format!("{first:?}").contains(first.key()));
        if let Some(valkey) = &place.valkey {
            let mut members = pool_members(valkey, first.key()).await?;
            members.sort();
            let mut expected = vec![
                first.identifier().to_string(),
                second.identifier().to_string(),
            ];
            expected.sort();
            assert_eq!(
                members
                    .iter()
                    .map(|(member, _)| member.clone())
                    .collect::<Vec<_>>(),
                expected
            );
            let now = now_in_ms()?;
            assert!(members
                .iter()
                .all(|(_, score)| now - 5_000 < *score && *score <= now));
            let ttl: i64 = valkey.pttl(first.key()).await?;
            assert!((4_000..=5_000).contains(&ttl), "{ttl}");
        }

        let started = Instant::now();
        match place
            .semaphore
            .acquire_permit(PermitRequest {
                acquire_timeout: Some(Duration::from_millis(300)),
                ..place.permit("pool", 2)
            })
            .await
        {
            Err(error) => assert_eq!(
                error.to_string(),
                format!(
                    "Acquire semaphore semaphore:{}-pool timeout",
                    place.namespace
                )
            ),
            Ok(_) => return Err("a full pool let a third holder in".into()),
        }
        assert!(started.elapsed() >= Duration::from_millis(300));

        place.semaphore.release_permit(&first).await?;
        assert!(!first.is_acquired());
        let third = place
            .semaphore
            .acquire_permit(place.permit_once("pool", 2))
            .await?;
        if let Some(valkey) = &place.valkey {
            let members = pool_members(valkey, first.key()).await?;
            assert!(members
                .iter()
                .all(|(member, _)| member != first.identifier()));
        }
        place.semaphore.release_permit(&second).await?;
        place.semaphore.release_permit(&third).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_more_than_its_limit_hold_a_permit_at_once() -> TestResult {
    for place in places("pool-limit").await? {
        let inside = Arc::new(AtomicUsize::new(0));
        let most_inside = Arc::new(AtomicUsize::new(0));
        let mut takers = Vec::new();
        for _ in 0..6 {
            let (semaphore, request) = (place.semaphore.clone(), place.permit("pool", 2));
            let (inside, most_inside) = (inside.clone(), most_inside.clone());
            takers.push(tokio::spawn(async move {
                let permit = semaphore.acquire_permit(request).await?;
                let now_inside = inside.fetch_add(1, Ordering::SeqCst) + 1;
                most_inside.fetch_max(now_inside, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(40)).await;
                inside.fetch_sub(1, Ordering::SeqCst);
                semaphore.release_permit(&permit).await
            }));
        }
        for taker in takers {
            taker.await??;
        }
        assert_eq!(most_inside.load(Ordering::SeqCst), 2);
    }
    Ok(())
}

#[tokio::test]
async fn a_held_permit_is_refreshed_and_one_dropped_lapses() -> TestResult {
    for place in places("permit-refreshed").await? {
        // Refreshed every 1.6 s.
        let permit = place
            .semaphore
            .acquire_permit(PermitRequest {
                lock_timeout: Some(Duration::from_millis(2_000)),
                ..place.permit("pool", 1)
            })
            .await?;
        tokio::time::sleep(Duration::from_millis(2_500)).await;
        assert!(permit.is_acquired());
        assert!(place
            .semaphore
            .acquire_permit(place.permit_once("pool", 1))
            .await
            .is_err_and(|error| error.is_timeout()));
        if let Some(valkey) = &place.valkey {
            let members = pool_members(valkey, permit.key()).await?;
            let now = now_in_ms()?;
            // Refreshed at 1.6 s: its score is younger than when it was taken.
            assert!(members
                .iter()
                .any(|(member, score)| member == permit.identifier() && now - *score < 1_500));
        }
        drop(permit);
        tokio::time::sleep(Duration::from_millis(2_200)).await;
        let next = place
            .semaphore
            .acquire_permit(place.permit_once("pool", 1))
            .await?;
        place.semaphore.release_permit(&next).await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_pool_asked_wrongly_takes_nothing() -> TestResult {
    for place in places("pool-asked").await? {
        match place
            .semaphore
            .acquire_permit(place.permit("pool", 0))
            .await
        {
            Err(SemaphoreError::Invalid(message)) => assert_eq!(message, PERMIT_LIMIT_ERROR),
            other => return Err(format!("a pool of no permits: {other:?}").into()),
        }
        // No time, or no try: not even a free pool's permit is taken.
        for request in [
            PermitRequest {
                acquire_timeout: Some(Duration::ZERO),
                ..place.permit("pool", 1)
            },
            PermitRequest {
                acquire_attempts_limit: Some(0),
                ..place.permit("pool", 1)
            },
        ] {
            assert!(place
                .semaphore
                .acquire_permit(request)
                .await
                .is_err_and(|error| error.is_timeout()));
        }
        // A wait of 0 is kept: the waiter tries again at once, until its time is up.
        let held = place
            .semaphore
            .acquire_permit(place.permit("pool", 1))
            .await?;
        assert!(place
            .semaphore
            .acquire_permit(PermitRequest {
                retry_interval: Some(Duration::ZERO),
                acquire_timeout: Some(Duration::from_millis(30)),
                ..place.permit("pool", 1)
            })
            .await
            .is_err_and(|error| error.is_timeout()));
        place.semaphore.release_permit(&held).await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_permit_taken_from_its_holder_is_told_once() -> TestResult {
    for place in places("lost-permit").await? {
        let Some(valkey) = &place.valkey else {
            continue;
        };
        let (callback, count, last) = counting_callback();
        // Refreshed every 80 ms.
        let permit = place
            .semaphore
            .acquire_permit(PermitRequest {
                lock_timeout: Some(Duration::from_millis(100)),
                on_lock_lost: Some(callback),
                ..place.permit("pool", 3)
            })
            .await?;
        let _: i64 = valkey
            .custom(
                CustomCommand::new_static("ZREM", ClusterHash::FirstKey, false),
                vec![permit.key(), permit.identifier()],
            )
            .await?;
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(!permit.is_acquired());
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert_eq!(
            last.lock().as_deref(),
            Some(format!("Lost semaphore for key semaphore:{}-pool", place.namespace).as_str())
        );
        place.semaphore.release_permit(&permit).await?;
    }
    Ok(())
}

#[tokio::test]
async fn what_valkey_cannot_answer_fails_without_marking_anything_lost() -> TestResult {
    let Some(url) = valkey_url("closed")? else {
        return Ok(());
    };
    // A client of the test's own, whose commands give up after a while: once it has quit,
    // what it is asked waits for a connection that never comes back.
    let client = fred::types::Builder::from_config(fred::types::config::Config::from_url(&url)?)
        .with_performance_config(|performance| {
            performance.default_command_timeout = Duration::from_millis(300);
        })
        .build()?;
    client.init().await?;
    let semaphore = Semaphore::new(client.clone());
    assert_eq!(format!("{semaphore:?}"), "Semaphore { store: \"valkey\" }");
    assert!(semaphore.is_connected());
    let namespace = format!("ou-cache-test:{}:closed", Uuid::new_v4());
    let lock = semaphore
        .lock(LockRequest {
            lock_timeout: Some(Duration::from_millis(2_000)),
            refresh_interval: Some(Duration::from_millis(50)),
            ..LockRequest::new(namespace.clone(), "lock")
        })
        .await?;
    let permit = semaphore
        .acquire_permit(PermitRequest {
            lock_timeout: Some(Duration::from_millis(100)),
            ..PermitRequest::new(namespace.clone(), "pool", 1)
        })
        .await?;
    client.quit().await?;
    assert!(!semaphore.is_connected());
    assert!(Semaphore::in_process().is_connected());
    // Refreshes fail meanwhile: each is logged and tried again, and nothing is lost.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(lock.is_acquired());
    assert!(permit.is_acquired());

    let within = Duration::from_secs(5);
    let failed =
        |result: Result<(), SemaphoreError>| matches!(result, Err(SemaphoreError::Valkey(_)));
    assert!(failed(
        tokio::time::timeout(within, semaphore.release(&lock)).await?
    ));
    assert!(lock.is_acquired());
    assert!(failed(
        tokio::time::timeout(within, semaphore.release_permit(&permit)).await?
    ));
    assert!(failed(
        tokio::time::timeout(within, semaphore.keep_lock(&lock))
            .await?
            .map(|_| ())
    ));
    assert!(failed(
        tokio::time::timeout(
            within,
            semaphore.lock(LockRequest::new(namespace.clone(), "other"))
        )
        .await?
        .map(|_| ())
    ));
    assert!(failed(
        tokio::time::timeout(
            within,
            semaphore.acquire_permit(PermitRequest::new(namespace, "other", 1))
        )
        .await?
        .map(|_| ())
    ));
    Ok(())
}

/// Every change of a record's state takes a lock: a page of many alerts would otherwise wait at
/// each of them for as long as Valkey is away.
#[tokio::test]
async fn a_lock_is_not_waited_for_while_valkey_is_away() -> TestResult {
    let Some(url) = valkey_url("away")? else {
        return Ok(());
    };
    let client =
        fred::types::Builder::from_config(fred::types::config::Config::from_url(&url)?).build()?;
    client.init().await?;
    let semaphore = Semaphore::new(client.clone());
    let held = semaphore
        .lock(LockRequest::new("ou-cache-test", "held as Valkey goes"))
        .await?;
    client.quit().await?;
    let asked = std::time::Instant::now();
    let answer = semaphore
        .lock(LockRequest::new("ou-cache-test", "away"))
        .await;
    assert!(matches!(answer, Err(SemaphoreError::Valkey(_))));
    assert!(semaphore.release(&held).await.is_err());
    assert!(asked.elapsed() < Duration::from_secs(1));
    Ok(())
}

/// A Valkey that is connected and does not answer holds a lock's taker up for ten seconds at
/// most, also with a client whose commands have no limit.
#[tokio::test]
async fn a_lock_is_not_waited_for_as_long_as_valkey_does_not_answer() -> TestResult {
    let Some(url) = valkey_url("silent")? else {
        return Ok(());
    };
    let client =
        fred::types::Builder::from_config(fred::types::config::Config::from_url(&url)?).build()?;
    client.init().await?;
    let semaphore = Semaphore::new(client.clone());
    // What comes first on the connection is answered last: everything after it waits.
    let blocked = client.clone();
    let blocking = tokio::spawn(async move {
        let command = CustomCommand::new_static("BLPOP", ClusterHash::FirstKey, false);
        let key = format!("ou-cache-test:{}:never-filled", Uuid::new_v4());
        blocked
            .custom::<Option<Vec<String>>, _>(command, vec![key, "12".to_string()])
            .await
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    let asked = std::time::Instant::now();
    let answer = semaphore
        .lock(LockRequest::new("ou-cache-test", "unanswered"))
        .await;
    assert!(matches!(answer, Err(SemaphoreError::Valkey(_))));
    let took = asked.elapsed().as_secs();
    assert!((9..12).contains(&took), "{took} s");
    blocking.await??;
    client.quit().await?;
    Ok(())
}

#[test]
fn errors_read_as_redis_semaphores() {
    let timeout = SemaphoreError::Timeout {
        kind: LockKind::Semaphore,
        key: "semaphore:ns-key".to_string(),
    };
    assert_eq!(
        timeout.to_string(),
        "Acquire semaphore semaphore:ns-key timeout"
    );
    let lost = LostLockError {
        kind: LockKind::Mutex,
        key: "mutex:ns-key".to_string(),
    };
    assert_eq!(lost.to_string(), "Lost mutex for key mutex:ns-key");
}
