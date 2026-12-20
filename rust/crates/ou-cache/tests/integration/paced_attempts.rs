//! Attempts in a row are slowed down the same way on one server and on many: the first few cost
//! nothing, then each waits, and of attempts made at the same moment one goes on.

use ou_cache::{
    AtomicCacheBackend, AttemptPace, CacheBackend, LocalCacheBackend, PacedAttempt,
    ValkeyCacheBackend,
};
use std::time::Duration;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PACE: AttemptPace = AttemptPace {
    before_waiting: 5,
    first_wait: Duration::from_secs(60),
    longest_wait: Duration::from_secs(3_600),
    forgotten_after: Duration::from_secs(86_400),
};

/// When the scenes begin, in milliseconds.
const START: i64 = 1_800_000_000_000;

fn allowed(in_a_row: u64, next_wait_seconds: u64) -> PacedAttempt {
    PacedAttempt::Allowed {
        in_a_row,
        next_wait: Duration::from_secs(next_wait_seconds),
    }
}

async fn attempts_are_paced<C: CacheBackend + AtomicCacheBackend>(cache: &C) -> TestResult {
    let key = format!("ou-cache-test:paced:{{{}}}", Uuid::new_v4());
    for in_a_row in 1..=4 {
        let attempt = cache.start_paced_attempt(&key, START, &PACE).await?;
        assert_eq!(attempt, allowed(in_a_row, 0));
    }
    let fifth = cache.start_paced_attempt(&key, START, &PACE).await?;
    assert_eq!(fifth, allowed(5, 60));

    // Asking while the wait runs changes nothing.
    for _ in 0..3 {
        let early = cache
            .start_paced_attempt(&key, START + 59_000, &PACE)
            .await?;
        let waiting = PacedAttempt::Waiting {
            in_a_row: 5,
            left: Duration::from_secs(1),
        };
        assert_eq!(early, waiting);
    }
    let after = START + 60_000;
    let sixth = cache.start_paced_attempt(&key, after, &PACE).await?;
    assert_eq!(sixth, allowed(6, 120));

    // Of attempts made at the same moment one goes on.
    let later = after + 120_000;
    let attempt = || cache.start_paced_attempt(&key, later, &PACE);
    let (a, b, c, d) = tokio::join!(attempt(), attempt(), attempt(), attempt());
    let mut went_on = Vec::new();
    for attempt in [a, b, c, d] {
        match attempt? {
            PacedAttempt::Waiting { in_a_row, left } => {
                assert_eq!((in_a_row, left.as_secs()), (7, 240));
            }
            went => went_on.push(went),
        }
    }
    assert_eq!(went_on, [allowed(7, 240)]);

    cache.delete(&key).await?;
    let afresh = cache.start_paced_attempt(&key, later, &PACE).await?;
    assert_eq!(afresh, allowed(1, 0));
    cache.delete(&key).await?;

    // Forgotten on their own some time after the last one.
    let soon = AttemptPace {
        before_waiting: 1,
        forgotten_after: Duration::from_secs(1),
        ..PACE
    };
    let first = cache.start_paced_attempt(&key, START, &soon).await?;
    assert_eq!(first, allowed(1, 60));
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    let again = cache.start_paced_attempt(&key, START, &soon).await?;
    assert_eq!(again, allowed(1, 60));
    cache.delete(&key).await?;

    // Something else under the key is no count of attempts, and is left as it is.
    cache
        .set(&key, "hello".to_string(), PACE.first_wait)
        .await?;
    let refused = cache.start_paced_attempt(&key, START, &PACE).await;
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(cache.get(&key).await?.as_deref(), Some("hello"));
    cache.delete(&key).await?;
    Ok(())
}

#[tokio::test]
async fn attempts_are_paced_on_one_server() -> TestResult {
    attempts_are_paced(&LocalCacheBackend::new(100)).await
}

#[tokio::test]
async fn attempts_are_paced_on_many_servers() -> TestResult {
    let url = match std::env::var("OU_TEST_VALKEY_URL") {
        Ok(url) if !url.trim().is_empty() => url,
        _ if std::env::var("OU_TEST_REQUIRE_SERVICES").as_deref() == Ok("1") => {
            return Err("OU_TEST_VALKEY_URL is not set and OU_TEST_REQUIRE_SERVICES=1".into());
        }
        _ => {
            println!("skipped: set OU_TEST_VALKEY_URL to run it against a real Valkey");
            return Ok(());
        }
    };
    attempts_are_paced(&ValkeyCacheBackend::connect(&url).await?).await
}
